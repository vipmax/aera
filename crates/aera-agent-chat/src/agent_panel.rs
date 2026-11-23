//! Shared agent session store and per-panel [`AgentPanel`] view.
//!
//! Multiple [`AgentPanel`] instances (for example, in different workspace slots)
//! can share one [`AgentSessionStore`], so each panel can independently view the
//! picker or a different running chat session side-by-side.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    Anchor, AnyElement, AnyView, App, AppContext as _, BorderStyle, Bounds, ClipboardItem, Context,
    Corners, CursorStyle, Edges, Entity, Focusable as _, FontWeight, Hsla, Image, ImageFormat,
    InteractiveElement, IntoElement, MouseButton, MouseDownEvent, ParentElement, PathBuilder,
    Pixels, Point, Render, ScrollHandle, SharedString, StatefulInteractiveElement, Subscription,
    WeakEntity, Window, anchored, canvas, deferred, div, font, img, prelude::*, px, quad, rgb,
    size,
};

use crate::acp_client::AcpLaunchConfig;
use crate::acp_profiles::base_profiles_dir;
use crate::acp_registry::{
    ACPRegistryAgentEntry, DEFAULT_REGISTRY_URL, InstalledAgent, default_bin_dir,
    default_installed_agents_path, default_registry_cache_path, fetch_registry,
    install_registry_agent, load_cached_registry, load_installed_agents, remove_installed_agent,
    run_on_tokio, save_installed_agents, upsert_installed_agent,
};
use crate::aura::render_agent_aura;
use crate::chat_view::{ChatView, ConfigOptionSelected};
use crate::model::AuthorRole;
use crate::text_input::{PromptInput, SubmitPrompt};
use crate::theme_vesper as v;

const AGENT_AVATAR_PNG: &[u8] = include_bytes!("../assets/avatar_agent.png");
const SEARCH_SVG_MUTED: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#A0A0A0" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><circle cx="7" cy="7" r="4.5"/><path d="M10.5 10.5L13.5 13.5"/></svg>"##;
const SEARCH_SVG_ACTIVE: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#FFC799" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><circle cx="7" cy="7" r="4.5"/><path d="M10.5 10.5L13.5 13.5"/></svg>"##;
const REFRESH_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#A0A0A0" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M13.5 8a5.5 5.5 0 1 1-1.4-3.65"/><path d="M13.5 2.5v2.75h-2.75"/></svg>"##;
const PERSON_CIRCLE_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#A0A0A0" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"><circle cx="8" cy="8" r="6.25"/><circle cx="8" cy="6.2" r="2"/><path d="M4.5 12.6a4.2 4.2 0 0 1 7 0"/></svg>"##;
const CHEVRON_DOWN_MUTED_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#A0A0A0" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M3.5 6L8 10.5L12.5 6"/></svg>"##;
const PLUS_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#A0A0A0" stroke-width="1.6" stroke-linecap="round"><path d="M8 3.25V12.75"/><path d="M3.25 8H12.75"/></svg>"##;
const ARROW_UP_DARK_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="#FFFFFF" stroke-width="2.0" stroke-linecap="round" stroke-linejoin="round"><path d="M8 12.2V3.8"/><path d="M4.3 7.5L8 3.8L11.7 7.5"/></svg>"##;

struct HeaderTooltip {
    text: SharedString,
}

impl HeaderTooltip {
    fn new(text: impl Into<SharedString>, cx: &mut App) -> AnyView {
        let text = text.into();
        cx.new(|_| Self { text }).into()
    }
}

impl Render for HeaderTooltip {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(px(8.))
            .py(px(4.))
            .rounded(px(5.))
            .bg(v::c(v::SURFACE))
            .border_1()
            .border_color(v::c(v::BORDER))
            .text_xs()
            .text_color(v::c(v::TEXT))
            .child(self.text.clone())
    }
}

/// A running agent session shared across panels.
pub struct AgentSession {
    pub id: usize,
    pub short_id: SharedString,
    pub agent_name: SharedString,
    pub profile: SharedString,
    pub agent: Option<InstalledAgent>,
    pub chat: Entity<ChatView>,
}

impl AgentSession {
    fn title(&self, cx: &App) -> SharedString {
        let model = &self.chat.read(cx).model;
        if let Some(first_user) = model
            .items
            .iter()
            .find(|item| item.author == AuthorRole::User && !item.markdown.trim().is_empty())
        {
            let line = first_user.markdown.lines().next().unwrap_or("").trim();
            if !line.is_empty() {
                return SharedString::from(line.to_string());
            }
        }
        SharedString::from(format!("{} #{}", self.agent_name, self.id))
    }

    fn message_count(&self, cx: &App) -> usize {
        self.chat.read(cx).model.items.len()
    }

    fn is_streaming(&self, cx: &App) -> bool {
        self.chat.read(cx).model.is_streaming
    }

    fn display_short_id(&self, cx: &App) -> SharedString {
        let chat = self.chat.read(cx);
        if self.agent.is_some() && !chat.is_connecting {
            let sid = chat.model.session_id.0.as_ref();
            if !sid.is_empty() {
                let prefix: String = sid.chars().take(8).collect();
                return SharedString::from(prefix);
            }
        }
        self.short_id.clone()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorktreeOption {
    pub path: PathBuf,
    pub branch: String,
    pub is_main: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorkInTarget {
    Existing(PathBuf),
    NewWorktree,
}

#[derive(Clone, Debug)]
pub struct AgentGroup {
    pub root_id: String,
    pub base: InstalledAgent,
    pub profiles: Vec<InstalledAgent>,
    pub selected: InstalledAgent,
}

/// Owns all running agent sessions, installed ACP agents, and registry state.
pub struct AgentSessionStore {
    sessions: Vec<AgentSession>,
    next_id: usize,
    installed_agents: Vec<InstalledAgent>,
    selected_profiles: BTreeMap<String, String>,
    settings: BTreeMap<String, String>,
    on_save_setting: Option<Arc<dyn Fn(&str, &str) + Send + Sync>>,
    repo_name: String,
    default_cwd: Option<PathBuf>,
    worktrees: Vec<WorktreeOption>,
    work_in: Option<WorkInTarget>,
    on_create_worktree: Option<Arc<dyn Fn(&Path) -> Result<WorktreeOption, String> + Send + Sync>>,
    registry_agents: Vec<ACPRegistryAgentEntry>,
    registry_loading: bool,
    registry_error: Option<String>,
    installing_agent_id: Option<String>,
    install_progress: f32,
    install_tasks: Vec<gpui::Task<()>>,
    _chat_subscriptions: Vec<(usize, Subscription)>,
}

impl AgentSessionStore {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self::build(BTreeMap::new(), None, cx)
    }

    pub fn new_with_settings(
        settings: BTreeMap<String, String>,
        on_save_setting: impl Fn(&str, &str) + Send + Sync + 'static,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::build(settings, Some(Arc::new(on_save_setting)), cx)
    }

    fn build(
        settings: BTreeMap<String, String>,
        on_save_setting: Option<Arc<dyn Fn(&str, &str) + Send + Sync>>,
        _cx: &mut Context<Self>,
    ) -> Self {
        let installed_agents = load_installed_agents(&default_installed_agents_path());
        let registry_agents = load_cached_registry(&default_registry_cache_path());
        let selected_profiles = settings
            .iter()
            .filter_map(|(key, value)| {
                key.strip_prefix("profile:")
                    .map(|root_id| (root_id.to_string(), value.clone()))
            })
            .collect();
        Self {
            sessions: Vec::new(),
            next_id: 1,
            installed_agents,
            selected_profiles,
            settings,
            on_save_setting,
            repo_name: String::new(),
            default_cwd: None,
            worktrees: Vec::new(),
            work_in: None,
            on_create_worktree: None,
            registry_agents,
            registry_loading: false,
            registry_error: None,
            installing_agent_id: None,
            install_progress: 0.0,
            install_tasks: Vec::new(),
            _chat_subscriptions: Vec::new(),
        }
    }

    fn save_setting(&mut self, key: String, value: String) {
        self.settings.insert(key.clone(), value.clone());
        if let Some(cb) = &self.on_save_setting {
            cb(&key, &value);
        }
    }

    fn config_options_for(&self, agent_id: &str) -> BTreeMap<String, String> {
        let prefix = format!("config:{agent_id}:");
        self.settings
            .iter()
            .filter_map(|(key, value)| {
                key.strip_prefix(&prefix)
                    .map(|option_id| (option_id.to_string(), value.clone()))
            })
            .collect()
    }

    pub fn sessions(&self) -> &[AgentSession] {
        &self.sessions
    }

    pub fn set_project_worktrees(
        &mut self,
        repo_name: String,
        default_cwd: Option<PathBuf>,
        worktrees: Vec<WorktreeOption>,
        cx: &mut Context<Self>,
    ) {
        self.repo_name = repo_name;
        self.default_cwd = default_cwd.clone();
        self.worktrees = worktrees;
        if let Some(WorkInTarget::Existing(ref p)) = self.work_in
            && !self.worktrees.iter().any(|w| &w.path == p)
        {
            self.work_in = default_cwd.map(WorkInTarget::Existing);
        } else if self.work_in.is_none()
            && let Some(cwd) = default_cwd
        {
            self.work_in = Some(WorkInTarget::Existing(cwd));
        }
        cx.notify();
    }

    pub fn set_worktree_creator(
        &mut self,
        cb: impl Fn(&Path) -> Result<WorktreeOption, String> + Send + Sync + 'static,
    ) {
        self.on_create_worktree = Some(Arc::new(cb));
    }

    pub fn set_work_in(&mut self, target: Option<WorkInTarget>, cx: &mut Context<Self>) {
        self.work_in = target;
        cx.notify();
    }

    pub fn work_in_target(&self) -> Option<&WorkInTarget> {
        self.work_in.as_ref()
    }

    pub fn worktrees(&self) -> &[WorktreeOption] {
        &self.worktrees
    }

    pub fn repo_name(&self) -> &str {
        &self.repo_name
    }

    pub fn work_in_label(&self) -> String {
        match &self.work_in {
            Some(WorkInTarget::NewWorktree) => "New worktree".to_string(),
            Some(WorkInTarget::Existing(p)) => self
                .worktrees
                .iter()
                .find(|w| w.path == *p)
                .map(|w| w.branch.clone())
                .or_else(|| {
                    p.file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .filter(|s| !s.is_empty())
                })
                .unwrap_or_else(|| "HEAD".to_string()),
            None => self
                .worktrees
                .first()
                .map(|w| w.branch.clone())
                .unwrap_or_else(|| {
                    if self.repo_name.is_empty() {
                        "current".to_string()
                    } else {
                        self.repo_name.clone()
                    }
                }),
        }
    }

    pub fn resolve_launch_cwd(&mut self, cx: &mut Context<Self>) -> PathBuf {
        let fallback = self
            .default_cwd
            .clone()
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/")));
        match &self.work_in {
            Some(WorkInTarget::NewWorktree) => {
                let base = self
                    .worktrees
                    .iter()
                    .find(|w| w.is_main)
                    .map(|w| w.path.clone())
                    .unwrap_or_else(|| fallback.clone());
                if let Some(ref creator) = self.on_create_worktree
                    && let Ok(created) = creator(&base)
                {
                    let path = created.path.clone();
                    self.worktrees.push(created);
                    self.work_in = Some(WorkInTarget::Existing(path.clone()));
                    cx.notify();
                    return path;
                }
                fallback
            }
            Some(WorkInTarget::Existing(p)) if p.is_dir() => p.clone(),
            _ => fallback,
        }
    }

    pub fn get(&self, id: usize) -> Option<&AgentSession> {
        self.sessions.iter().find(|session| session.id == id)
    }

    pub fn installed_agents(&self) -> &[InstalledAgent] {
        &self.installed_agents
    }

    pub fn agent_groups(&self) -> Vec<AgentGroup> {
        let mut order: Vec<String> = Vec::new();
        let mut by_root: BTreeMap<String, Vec<InstalledAgent>> = BTreeMap::new();
        for agent in &self.installed_agents {
            let root = agent.root_agent_id();
            if !by_root.contains_key(&root) {
                order.push(root.clone());
            }
            by_root.entry(root).or_default().push(agent.clone());
        }

        order
            .into_iter()
            .filter_map(|root_id| {
                let profiles = by_root.remove(&root_id)?;
                let base = profiles
                    .iter()
                    .find(|a| a.is_default_profile())
                    .cloned()
                    .unwrap_or_else(|| profiles[0].clone());
                let selected = self
                    .selected_profiles
                    .get(&root_id)
                    .and_then(|sel_id| profiles.iter().find(|a| &a.id == sel_id))
                    .cloned()
                    .unwrap_or_else(|| base.clone());
                Some(AgentGroup {
                    root_id,
                    base,
                    profiles,
                    selected,
                })
            })
            .collect()
    }

    pub fn select_profile(&mut self, root_id: &str, agent_id: &str, cx: &mut Context<Self>) {
        self.selected_profiles
            .insert(root_id.to_string(), agent_id.to_string());
        self.save_setting(format!("profile:{root_id}"), agent_id.to_string());
        cx.notify();
    }

    pub fn rename_profile(
        &mut self,
        agent_id: &str,
        new_name: &str,
        cx: &mut Context<Self>,
    ) {
        let trimmed = new_name.trim();
        if trimmed.is_empty() {
            return;
        }
        let mut next = self.installed_agents.clone();
        if let Some(target) = next.iter_mut().find(|a| a.id == agent_id) {
            target.profile = Some(trimmed.to_string());
            if save_installed_agents(&default_installed_agents_path(), &next).is_ok() {
                self.installed_agents = next;
                cx.notify();
            }
        }
    }

    pub fn registry_agents(&self) -> &[ACPRegistryAgentEntry] {
        &self.registry_agents
    }

    pub fn is_installed(&self, agent_id: &str) -> bool {
        self.installed_agents.iter().any(|a| a.id == agent_id)
    }

    fn available_avatar_profiles(&self) -> Vec<(String, String)> {
        let mut profiles: Vec<(String, String)> = self
            .installed_agents
            .iter()
            .map(|a| {
                let label = if a.is_default_profile() {
                    a.name.clone()
                } else {
                    format!("{} ({})", a.name, a.profile_display_name())
                };
                (a.id.clone(), label)
            })
            .collect();
        profiles.push(("mock".to_string(), "Mock Agent".to_string()));
        profiles
    }

    fn saved_user_avatar_path(&self) -> Option<PathBuf> {
        self.settings
            .get("avatar:user:path")
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
    }

    fn saved_agent_avatar_paths(&self) -> BTreeMap<String, PathBuf> {
        self.settings
            .iter()
            .filter_map(|(k, v)| {
                let agent_id = k.strip_prefix("avatar:agent:")?.strip_suffix(":path")?;
                if v.is_empty() {
                    None
                } else {
                    Some((agent_id.to_string(), PathBuf::from(v)))
                }
            })
            .collect()
    }

    fn saved_avatar_size(&self) -> Option<f32> {
        self.settings
            .get("chat:avatar_size")
            .and_then(|v| v.parse::<f32>().ok())
    }

    fn handle_chat_option_selected(
        &mut self,
        default_agent_id: &str,
        ev: &ConfigOptionSelected,
        cx: &mut Context<Self>,
    ) {
        if ev.option_id == "__avatar_size__" {
            self.save_setting("chat:avatar_size".to_string(), ev.value.clone());
            if let Ok(size) = ev.value.parse::<f32>() {
                for sess in &self.sessions {
                    sess.chat
                        .update(cx, |chat, cx| chat.set_avatar_size(size, cx));
                }
            }
            return;
        }
        if ev.option_id == "__avatar_user_path__" {
            self.save_setting("avatar:user:path".to_string(), ev.value.clone());
            let bytes = if ev.value.is_empty() {
                ChatView::default_user_avatar_bytes().to_vec()
            } else {
                std::fs::read(&ev.value).unwrap_or_else(|_| ChatView::default_user_avatar_bytes().to_vec())
            };
            for sess in &self.sessions {
                let b = bytes.clone();
                sess.chat
                    .update(cx, |chat, cx| chat.apply_custom_avatars(Some(b), None, cx));
            }
            return;
        }
        if let Some(target_id) = ev.option_id.strip_prefix("__avatar_agent_path__:") {
            self.save_setting(format!("avatar:agent:{target_id}:path"), ev.value.clone());
            let bytes = if ev.value.is_empty() {
                ChatView::default_agent_avatar_bytes().to_vec()
            } else {
                std::fs::read(&ev.value).unwrap_or_else(|_| ChatView::default_agent_avatar_bytes().to_vec())
            };
            let new_paths = self.saved_agent_avatar_paths();
            for sess in &self.sessions {
                let b = bytes.clone();
                let paths = new_paths.clone();
                sess.chat.update(cx, |chat, cx| {
                    chat.saved_agent_avatar_paths = paths;
                    if chat.agent_id == target_id {
                        chat.apply_custom_avatars(None, Some(b), cx);
                    }
                });
            }
            return;
        }
        self.save_setting(
            format!("config:{default_agent_id}:{}", ev.option_id),
            ev.value.clone(),
        );
    }

    /// Starts a new Mock Agent session and returns its id.
    pub fn launch_mock_agent(&mut self, window: &mut Window, cx: &mut Context<Self>) -> usize {
        let id = self.next_id;
        self.next_id += 1;

        let short_id =
            SharedString::from(format!("{:08x}", 0xE3C0_E920u32.wrapping_add(id as u32)));
        let saved_config = self.config_options_for("mock");
        let profiles = self.available_avatar_profiles();
        let user_path = self.saved_user_avatar_path();
        let agent_paths = self.saved_agent_avatar_paths();
        let avatar_size = self.saved_avatar_size();
        let chat = cx.new(|cx| {
            ChatView::new(window, cx)
                .with_titlebar(false)
                .with_saved_config_options(saved_config)
                .with_avatar_settings(
                    "mock".to_string(),
                    "Mock Agent".to_string(),
                    profiles,
                    user_path,
                    agent_paths,
                    avatar_size,
                )
        });
        let sub = cx.observe(&chat, |_, _, cx| cx.notify());
        let sub_cfg = cx.subscribe(&chat, |store, _, ev: &ConfigOptionSelected, cx| {
            store.handle_chat_option_selected("mock", ev, cx);
        });

        self.sessions.push(AgentSession {
            id,
            short_id,
            agent_name: SharedString::from("Mock Agent"),
            profile: SharedString::from("Default"),
            agent: None,
            chat,
        });
        self._chat_subscriptions.push((id, sub));
        self._chat_subscriptions.push((id, sub_cfg));
        cx.notify();
        id
    }

    /// Starts a new real ACP agent session and returns its id.
    pub fn launch_acp_agent(
        &mut self,
        agent: &InstalledAgent,
        cwd: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> usize {
        let id = self.next_id;
        self.next_id += 1;

        let short_id =
            SharedString::from(format!("{:08x}", 0xA3C0_0000u32.wrapping_add(id as u32)));
        let launch_cfg = AcpLaunchConfig::from_installed(agent, cwd);
        let saved_config = self.config_options_for(&agent.id);
        let profiles = self.available_avatar_profiles();
        let user_path = self.saved_user_avatar_path();
        let agent_paths = self.saved_agent_avatar_paths();
        let avatar_size = self.saved_avatar_size();
        let agent_id_str = agent.id.clone();
        let agent_label_str = agent.name.clone();
        let chat = cx.new(|cx| {
            ChatView::new_acp(launch_cfg, window, cx)
                .with_titlebar(false)
                .with_saved_config_options(saved_config)
                .with_avatar_settings(
                    agent_id_str,
                    agent_label_str,
                    profiles,
                    user_path,
                    agent_paths,
                    avatar_size,
                )
        });
        let sub = cx.observe(&chat, |_, _, cx| cx.notify());
        let agent_id = agent.id.clone();
        let sub_cfg = cx.subscribe(&chat, move |store, _, ev: &ConfigOptionSelected, cx| {
            store.handle_chat_option_selected(&agent_id, ev, cx);
        });

        self.sessions.push(AgentSession {
            id,
            short_id,
            agent_name: SharedString::from(agent.name.clone()),
            profile: SharedString::from(agent.profile_display_name()),
            agent: Some(agent.clone()),
            chat,
        });
        self._chat_subscriptions.push((id, sub));
        self._chat_subscriptions.push((id, sub_cfg));
        cx.notify();
        id
    }

    /// Stops and removes a running session by id.
    pub fn close_session(&mut self, id: usize, cx: &mut Context<Self>) {
        if let Some(session) = self.sessions.iter().find(|s| s.id == id) {
            let chat = session.chat.clone();
            chat.update(cx, |view, _| view.shutdown());
        }
        let before = self.sessions.len();
        self.sessions.retain(|s| s.id != id);
        self._chat_subscriptions.retain(|(sid, _)| *sid != id);
        if self.sessions.len() != before {
            cx.notify();
        }
    }

    /// Fetches the ACP Registry manifest asynchronously via Tokio + reqwest.
    pub fn refresh_registry(&mut self, force_refresh: bool, cx: &mut Context<Self>) {
        if self.registry_loading {
            return;
        }
        self.registry_loading = true;
        self.registry_error = None;
        cx.notify();

        let cache_path = default_registry_cache_path();
        cx.spawn(async move |this, cx| {
            let result = run_on_tokio(async move {
                fetch_registry(DEFAULT_REGISTRY_URL, &cache_path, force_refresh).await
            })
            .await;

            let _ = this.update(cx, |store, cx| {
                store.registry_loading = false;
                match result {
                    Ok(agents) => {
                        store.registry_agents = agents;
                        store.registry_error = None;
                    }
                    Err(err) => {
                        store.registry_error = Some(err);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Installs an agent from the ACP Registry (npx or native binary download).
    pub fn install_from_registry(
        &mut self,
        entry: ACPRegistryAgentEntry,
        cx: &mut Context<Self>,
    ) {
        if self.installing_agent_id.is_some() {
            return;
        }
        self.installing_agent_id = Some(entry.id.clone());
        self.install_progress = 0.0;
        self.registry_error = None;
        self.install_tasks.clear();
        cx.notify();

        let (prog_tx, prog_rx) = async_channel::unbounded::<f32>();
        let prog_task = cx.spawn(async move |this, cx| {
            while let Ok(p) = prog_rx.recv().await {
                let updated = this.update(cx, |store, cx| {
                    store.install_progress = p;
                    cx.notify();
                });
                if updated.is_err() {
                    break;
                }
            }
        });

        let bin_dir = default_bin_dir();
        let installed_path = default_installed_agents_path();
        let main_task = cx.spawn(async move |this, cx| {
            let result = run_on_tokio(async move {
                install_registry_agent(&entry, &bin_dir, &installed_path, Some(prog_tx)).await
            })
            .await;

            let _ = this.update(cx, |store, cx| {
                store.installing_agent_id = None;
                store.install_progress = 0.0;
                store.install_tasks.clear();
                match result {
                    Ok(_) => {
                        store.installed_agents =
                            load_installed_agents(&default_installed_agents_path());
                        store.registry_error = None;
                    }
                    Err(err) => {
                        store.registry_error = Some(err);
                    }
                }
                cx.notify();
            });
        });

        self.install_tasks = vec![prog_task, main_task];
    }

    pub fn cancel_install(&mut self, cx: &mut Context<Self>) {
        self.install_tasks.clear();
        self.installing_agent_id = None;
        self.install_progress = 0.0;
        cx.notify();
    }

    /// Creates an isolated profile copy of `base_agent` under `~/aera/profiles/<id>`.
    pub fn create_profile(
        &mut self,
        base_agent: &InstalledAgent,
        profile_name: &str,
        cx: &mut Context<Self>,
    ) -> Result<InstalledAgent, String> {
        let existing_ids: Vec<String> = self.installed_agents.iter().map(|a| a.id.clone()).collect();
        let new_agent = base_agent.duplicating_with_profile(profile_name, &existing_ids);
        let root_id = new_agent.root_agent_id();
        let updated = upsert_installed_agent(&default_installed_agents_path(), new_agent.clone())?;
        self.installed_agents = updated;
        self.selected_profiles.insert(root_id, new_agent.id.clone());
        cx.notify();
        Ok(new_agent)
    }

    /// Removes an installed agent or profile. Keeps the shared binary if other profiles still use it.
    pub fn remove_agent(&mut self, agent_id: &str, cx: &mut Context<Self>) {
        let root_id = self
            .installed_agents
            .iter()
            .find(|a| a.id == agent_id)
            .map(InstalledAgent::root_agent_id);

        let profile_dir = base_profiles_dir().join(agent_id);
        if profile_dir.exists() {
            let _ = std::fs::remove_dir_all(&profile_dir);
        }

        let remaining_with_same_root = root_id.as_ref().is_some_and(|root| {
            self.installed_agents
                .iter()
                .any(|a| a.id != agent_id && a.root_agent_id() == *root)
        });

        if remaining_with_same_root {
            let mut next = self.installed_agents.clone();
            next.retain(|a| a.id != agent_id);
            if save_installed_agents(&default_installed_agents_path(), &next).is_ok() {
                self.installed_agents = next;
                cx.notify();
            }
        } else if let Ok(updated) = remove_installed_agent(
            &default_installed_agents_path(),
            &default_bin_dir(),
            agent_id,
        ) {
            self.installed_agents = updated;
            cx.notify();
        }
    }
}

#[derive(Clone, Copy)]
enum SessionListKind {
    Empty,
    Popover,
}

impl SessionListKind {
    const fn row_prefix(self) -> &'static str {
        match self {
            Self::Empty => "running-agent-session",
            Self::Popover => "popover-agent-session",
        }
    }

    const fn scroll_id(self) -> &'static str {
        match self {
            Self::Empty => "running-agent-session-scroll",
            Self::Popover => "popover-agent-session-scroll",
        }
    }

    const fn max_height(self) -> f32 {
        match self {
            Self::Empty => 260.0,
            Self::Popover => 340.0,
        }
    }
}

struct SessionContextMenu {
    session_id: usize,
    short_id: SharedString,
    position: Point<Pixels>,
}

struct AutoHideScrollbar {
    handle: ScrollHandle,
    visible: bool,
    seq: u64,
}

impl AutoHideScrollbar {
    fn new() -> Self {
        Self {
            handle: ScrollHandle::new(),
            visible: false,
            seq: 0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ProfileMenuMode {
    List,
    NewProfile,
    RenameProfile { target_id: String },
}

#[derive(Clone, Debug)]
struct ProfileMenuState {
    root_id: String,
    anchor: Point<Pixels>,
    mode: ProfileMenuMode,
}

/// Per-panel view that switches between the "Choose an Agent" picker and
/// whichever [`AgentSession`] is open in this panel.
pub struct AgentPanel {
    store: Entity<AgentSessionStore>,
    self_handle: WeakEntity<Self>,
    active_session: Option<usize>,
    last_selected: Option<usize>,
    context_menu: Option<SessionContextMenu>,
    sessions_popover: Option<Point<Pixels>>,
    popover_scroll: AutoHideScrollbar,
    empty_scroll: AutoHideScrollbar,
    registry_scroll: AutoHideScrollbar,
    show_registry: bool,
    registry_search_open: bool,
    registry_search: Entity<PromptInput>,
    profile_menu: Option<ProfileMenuState>,
    profile_name_input: Entity<PromptInput>,
    work_in_menu: Option<Point<Pixels>>,
    work_in_filter: Entity<PromptInput>,
    work_in_scroll: AutoHideScrollbar,
    selector_bounds: Rc<Cell<Bounds<Pixels>>>,
    agent_avatar: Arc<Image>,
    search_icon: Arc<Image>,
    search_icon_active: Arc<Image>,
    refresh_icon: Arc<Image>,
    person_icon: Arc<Image>,
    chevron_down_icon: Arc<Image>,
    plus_icon: Arc<Image>,
    arrow_up_icon: Arc<Image>,
    _search_sub: Subscription,
    _profile_sub: Subscription,
    _work_in_sub: Subscription,
    _store_sub: Subscription,
}

impl AgentPanel {
    /// Creates a panel backed by a shared [`AgentSessionStore`].
    pub fn new(store: Entity<AgentSessionStore>, cx: &mut Context<Self>) -> Self {
        let sub = cx.observe(&store, |this, store, cx| {
            let store_ref = store.read(cx);
            if let Some(id) = this.active_session
                && store_ref.get(id).is_none()
            {
                this.active_session = None;
            }
            if let Some(id) = this.last_selected
                && store_ref.get(id).is_none()
            {
                this.last_selected = store_ref.sessions().last().map(|s| s.id);
            }
            if let Some(menu) = &this.context_menu
                && store_ref.get(menu.session_id).is_none()
            {
                this.context_menu = None;
            }
            cx.notify();
        });

        let registry_search = cx.new(|cx| PromptInput::new("Search ACP agents…", cx));
        let search_sub = cx.observe(&registry_search, |_, _, cx| cx.notify());

        let profile_name_input =
            cx.new(|cx| PromptInput::new("Profile name (e.g. Work)…", cx));
        let profile_sub = cx.subscribe(&profile_name_input, |this, _, _: &SubmitPrompt, cx| {
            this.submit_new_profile(cx);
        });

        let work_in_filter = cx.new(|cx| PromptInput::new("Filter worktrees…", cx));
        let work_in_sub = cx.observe(&work_in_filter, |_, _, cx| cx.notify());

        Self {
            store,
            self_handle: cx.weak_entity(),
            active_session: None,
            last_selected: None,
            context_menu: None,
            sessions_popover: None,
            popover_scroll: AutoHideScrollbar::new(),
            empty_scroll: AutoHideScrollbar::new(),
            registry_scroll: AutoHideScrollbar::new(),
            show_registry: false,
            registry_search_open: false,
            registry_search,
            profile_menu: None,
            profile_name_input,
            work_in_menu: None,
            work_in_filter,
            work_in_scroll: AutoHideScrollbar::new(),
            selector_bounds: Rc::new(Cell::new(Bounds::default())),
            agent_avatar: Arc::new(Image::from_bytes(
                ImageFormat::Png,
                AGENT_AVATAR_PNG.to_vec(),
            )),
            search_icon: Arc::new(Image::from_bytes(ImageFormat::Svg, SEARCH_SVG_MUTED.to_vec())),
            search_icon_active: Arc::new(Image::from_bytes(
                ImageFormat::Svg,
                SEARCH_SVG_ACTIVE.to_vec(),
            )),
            refresh_icon: Arc::new(Image::from_bytes(ImageFormat::Svg, REFRESH_SVG.to_vec())),
            person_icon: Arc::new(Image::from_bytes(
                ImageFormat::Svg,
                PERSON_CIRCLE_SVG.to_vec(),
            )),
            chevron_down_icon: Arc::new(Image::from_bytes(
                ImageFormat::Svg,
                CHEVRON_DOWN_MUTED_SVG.to_vec(),
            )),
            plus_icon: Arc::new(Image::from_bytes(ImageFormat::Svg, PLUS_SVG.to_vec())),
            arrow_up_icon: Arc::new(Image::from_bytes(
                ImageFormat::Svg,
                ARROW_UP_DARK_SVG.to_vec(),
            )),
            _search_sub: search_sub,
            _profile_sub: profile_sub,
            _work_in_sub: work_in_sub,
            _store_sub: sub,
        }
    }

    /// Convenience constructor for embedders that only need a single panel.
    pub fn standalone(cx: &mut Context<Self>) -> Self {
        let store = cx.new(AgentSessionStore::new);
        Self::new(store, cx)
    }

    /// `true` when viewing a specific agent's chat session rather than the picker.
    pub fn is_in_session(&self) -> bool {
        self.active_session.is_some()
    }

    /// Id of the session currently open in this panel, if any.
    pub fn active_session_id(&self) -> Option<usize> {
        self.active_session
    }

    /// Name of the active session's agent, if a session is currently open.
    pub fn active_agent_title(&self, cx: &App) -> Option<SharedString> {
        let id = self.active_session?;
        self.store
            .read(cx)
            .get(id)
            .map(|session| session.agent_name.clone())
    }

    /// Renders the compact model/config selector, context ring, stop/send, and `+` button
    /// for the panel header.
    pub fn render_header_selector(&self, accent: Hsla, cx: &App) -> Option<AnyElement> {
        let id = self.active_session?;
        let session = self.store.read(cx).get(id)?;
        let chat = session.chat.clone();
        let chat_ref = chat.read(cx);
        let has_config_options = !chat_ref.model.config_options.is_empty();
        let label = chat_ref.model.selected_model_label().to_string();
        let chevron = chat_ref.chevron_down.clone();
        let is_streaming = chat_ref.model.is_streaming;
        let can_send = chat_ref.can_send(cx);
        let context_usage = chat_ref.model.context_usage;
        let context_pct = context_usage.map_or(0, |u| u.percentage());
        let context_tooltip: SharedString = context_usage
            .map_or_else(|| "Context usage: 0%".to_string(), |u| u.tooltip_text())
            .into();

        let bounds_for_canvas = Rc::clone(&self.selector_bounds);
        let bounds_for_click = Rc::clone(&self.selector_bounds);
        let chat_for_menu = chat.clone();
        let chat_for_action = chat.clone();
        let panel_for_new = self.self_handle.clone();
        let plus_icon = self.plus_icon.clone();
        let arrow_up_icon = self.arrow_up_icon.clone();

        let model_selector = has_config_options.then(|| {
            div()
                .id(("header-model-selector", id))
                .relative()
                .h(px(22.))
                .px(px(6.))
                .rounded(px(5.))
                .hover(|s| s.bg(v::c(v::HOVER)))
                .cursor(CursorStyle::PointingHand)
                .flex()
                .items_center()
                .gap(px(4.))
                .text_xs()
                .font_weight(FontWeight::BOLD)
                .text_color(v::c(v::FG))
                .child(
                    canvas(
                        move |bounds, _, _| {
                            bounds_for_canvas.set(bounds);
                        },
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .inset_0(),
                )
                .child(div().truncate().child(label))
                .child(img(chevron).w(px(11.)).h(px(11.)).flex_shrink_0())
                .on_mouse_down(MouseButton::Left, move |ev: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    let b = bounds_for_click.get();
                    let anchor = if b.size.width > px(0.) {
                        Point::new(b.origin.x, b.bottom() + px(4.))
                    } else {
                        Point::new(ev.position.x, ev.position.y + px(12.))
                    };
                    chat_for_menu.update(cx, |chat, cx| chat.toggle_config_menu(anchor, cx));
                })
                .into_any_element()
        });

        let context_ring = div()
            .id(("header-context-ring", id))
            .w(px(24.))
            .h(px(22.))
            .rounded(px(5.))
            .flex()
            .items_center()
            .justify_center()
            .flex_shrink_0()
            .tooltip(move |_, cx| HeaderTooltip::new(context_tooltip.clone(), cx))
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, _| {
                        let center = Point::new(
                            bounds.origin.x + bounds.size.width * 0.5,
                            bounds.origin.y + bounds.size.height * 0.5,
                        );
                        let radius = 5.2_f32;

                        let mut track = PathBuilder::stroke(px(1.4));
                        for i in 0..=32 {
                            let angle = (i as f32 / 32.0) * std::f32::consts::TAU;
                            let pt = Point::new(
                                center.x + px(radius * angle.cos()),
                                center.y + px(radius * angle.sin()),
                            );
                            if i == 0 {
                                track.move_to(pt);
                            } else {
                                track.line_to(pt);
                            }
                        }
                        if let Ok(path) = track.build() {
                            window.paint_path(path, v::c(v::MUTED).opacity(0.25));
                        }

                        if context_pct > 0 {
                            let fraction = (f32::from(context_pct) / 100.0).clamp(0.0, 1.0);
                            let steps = ((fraction * 32.0).ceil() as usize).max(2);
                            let total_angle = fraction * std::f32::consts::TAU;
                            let start_angle = -std::f32::consts::FRAC_PI_2;

                            let mut arc = PathBuilder::stroke(px(1.4));
                            for i in 0..=steps {
                                let angle = start_angle + (i as f32 / steps as f32) * total_angle;
                                let pt = Point::new(
                                    center.x + px(radius * angle.cos()),
                                    center.y + px(radius * angle.sin()),
                                );
                                if i == 0 {
                                    arc.move_to(pt);
                                } else {
                                    arc.line_to(pt);
                                }
                            }
                            if let Ok(path) = arc.build() {
                                window.paint_path(path, v::c(v::MUTED).opacity(0.85));
                            }
                        }
                    },
                )
                .w(px(13.))
                .h(px(13.)),
            );

        let send_or_stop = if is_streaming {
            div()
                .id(("header-stop-btn", id))
                .w(px(24.))
                .h(px(22.))
                .rounded(px(5.))
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .cursor(CursorStyle::PointingHand)
                .hover(|s| s.bg(v::c(v::HOVER)))
                .tooltip(|_, cx| HeaderTooltip::new("Stop Generation", cx))
                .child(
                    div()
                        .w(px(10.))
                        .h(px(10.))
                        .rounded(px(2.5))
                        .bg(rgb(0xEF4444).opacity(0.9)),
                )
                .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                    cx.stop_propagation();
                    chat_for_action.update(cx, |chat, cx| chat.cancel_turn(cx));
                })
        } else {
            let circle_bg = if can_send {
                accent
            } else {
                v::c(v::MUTED).opacity(0.28)
            };
            let arrow_opacity = if can_send { 1.0 } else { 0.45 };
            div()
                .id(("header-send-btn", id))
                .w(px(24.))
                .h(px(22.))
                .rounded(px(5.))
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .when(can_send, |d| {
                    d.cursor(CursorStyle::PointingHand)
                        .hover(|s| s.bg(v::c(v::HOVER)))
                })
                .tooltip(|_, cx| HeaderTooltip::new("Send Message (Enter)", cx))
                .child(
                    div()
                        .w(px(15.))
                        .h(px(15.))
                        .rounded_full()
                        .bg(circle_bg)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            img(arrow_up_icon)
                                .w(px(10.))
                                .h(px(10.))
                                .opacity(arrow_opacity),
                        ),
                )
                .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                    cx.stop_propagation();
                    if can_send {
                        chat_for_action.update(cx, |chat, cx| chat.submit_input(cx));
                    }
                })
        };

        let new_session_btn = div()
            .id(("header-new-session-btn", id))
            .w(px(24.))
            .h(px(22.))
            .rounded(px(5.))
            .flex()
            .items_center()
            .justify_center()
            .flex_shrink_0()
            .cursor(CursorStyle::PointingHand)
            .hover(|s| s.bg(v::c(v::HOVER)))
            .tooltip(|_, cx| HeaderTooltip::new("New Agent Session", cx))
            .child(img(plus_icon).w(px(12.)).h(px(12.)))
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                cx.stop_propagation();
                if let Some(panel) = panel_for_new.upgrade() {
                    panel.update(cx, |panel, cx| {
                        panel.start_new_session_like(id, window, cx);
                    });
                }
            });

        Some(
            div()
                .flex()
                .items_center()
                .gap(px(2.))
                .when_some(model_selector, |d, el| d.child(el))
                .child(context_ring)
                .child(send_or_stop)
                .child(new_session_btn)
                .into_any_element(),
        )
    }

    /// Starts a new session using the same agent (or Mock Agent) as `id` and opens it here.
    pub fn start_new_session_like(
        &mut self,
        id: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let agent = self
            .store
            .read(cx)
            .get(id)
            .and_then(|session| session.agent.clone());
        match agent {
            Some(installed) => self.launch_acp_agent(&installed, window, cx),
            None => self.launch_mock_agent(window, cx),
        }
    }

    /// Returns from the active chat session back to the empty agent panel.
    pub fn go_back(&mut self, cx: &mut Context<Self>) {
        self.sessions_popover = None;
        if self.active_session.take().is_some() {
            cx.notify();
        }
    }

    /// Toggles the quick-switch sessions popover anchored at `anchor`.
    pub fn toggle_sessions_popover(&mut self, anchor: Point<Pixels>, cx: &mut Context<Self>) {
        if self.sessions_popover.is_some() {
            self.sessions_popover = None;
        } else {
            if let Some(id) = self.active_session
                && let Some(session) = self.store.read(cx).get(id)
            {
                let chat = session.chat.clone();
                chat.update(cx, |chat, cx| chat.close_config_menu(cx));
            }
            self.sessions_popover = Some(anchor);
        }
        cx.notify();
    }

    pub fn close_sessions_popover(&mut self, cx: &mut Context<Self>) {
        if self.sessions_popover.take().is_some() {
            cx.notify();
        }
    }

    /// Starts a new Mock Agent session in the shared store and opens it here.
    pub fn launch_mock_agent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sessions_popover = None;
        self.show_registry = false;
        let id = self
            .store
            .update(cx, |store, cx| store.launch_mock_agent(window, cx));
        if let Some(session) = self.store.read(cx).get(id) {
            let focus = session.chat.read(cx).input_focus_handle(cx);
            window.focus(&focus, cx);
        }
        self.active_session = Some(id);
        self.last_selected = Some(id);
        cx.notify();
    }

    /// Starts a new real ACP agent session in the shared store and opens it here.
    pub fn launch_acp_agent(
        &mut self,
        agent: &InstalledAgent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sessions_popover = None;
        self.work_in_menu = None;
        self.show_registry = false;
        let id = self.store.update(cx, |store, cx| {
            let cwd = store.resolve_launch_cwd(cx);
            store.launch_acp_agent(agent, cwd, window, cx)
        });
        if let Some(session) = self.store.read(cx).get(id) {
            let focus = session.chat.read(cx).input_focus_handle(cx);
            window.focus(&focus, cx);
        }
        self.active_session = Some(id);
        self.last_selected = Some(id);
        cx.notify();
    }

    pub fn open_registry(&mut self, cx: &mut Context<Self>) {
        self.show_registry = true;
        let is_empty = self.store.read(cx).registry_agents().is_empty();
        if is_empty {
            self.store
                .update(cx, |store, cx| store.refresh_registry(false, cx));
        }
        cx.notify();
    }

    pub fn close_registry(&mut self, cx: &mut Context<Self>) {
        self.show_registry = false;
        self.registry_search_open = false;
        self.registry_search
            .update(cx, |input, cx| input.set_value("", cx));
        cx.notify();
    }

    pub fn toggle_registry_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.registry_search_open = !self.registry_search_open;
        if self.registry_search_open {
            let focus = self.registry_search.focus_handle(cx);
            window.focus(&focus, cx);
        } else {
            self.registry_search
                .update(cx, |input, cx| input.set_value("", cx));
        }
        cx.notify();
    }

    pub fn open_profile_menu(
        &mut self,
        root_id: String,
        anchor: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        if self
            .profile_menu
            .as_ref()
            .is_some_and(|m| m.root_id == root_id)
        {
            self.profile_menu = None;
        } else {
            self.profile_menu = Some(ProfileMenuState {
                root_id,
                anchor,
                mode: ProfileMenuMode::List,
            });
        }
        cx.notify();
    }

    pub fn close_profile_menu(&mut self, cx: &mut Context<Self>) {
        if self.profile_menu.take().is_some() {
            self.profile_name_input
                .update(cx, |input, cx| input.set_value("", cx));
            cx.notify();
        }
    }

    pub fn enter_new_profile_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(menu) = &mut self.profile_menu {
            menu.mode = ProfileMenuMode::NewProfile;
            self.profile_name_input
                .update(cx, |input, cx| input.set_value("", cx));
            let focus = self.profile_name_input.focus_handle(cx);
            window.focus(&focus, cx);
            cx.notify();
        }
    }

    pub fn enter_rename_profile_mode(
        &mut self,
        target_id: String,
        current_name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(menu) = &mut self.profile_menu {
            menu.mode = ProfileMenuMode::RenameProfile { target_id };
            self.profile_name_input
                .update(cx, |input, cx| input.set_value(&current_name, cx));
            let focus = self.profile_name_input.focus_handle(cx);
            window.focus(&focus, cx);
            cx.notify();
        }
    }

    pub fn submit_new_profile(&mut self, cx: &mut Context<Self>) {
        let Some(menu) = self.profile_menu.take() else {
            return;
        };
        let profile_name = self.profile_name_input.read(cx).value().trim().to_string();
        self.profile_name_input
            .update(cx, |input, cx| input.set_value("", cx));
        if profile_name.is_empty() {
            cx.notify();
            return;
        }
        match menu.mode {
            ProfileMenuMode::NewProfile => {
                let base = self
                    .store
                    .read(cx)
                    .agent_groups()
                    .into_iter()
                    .find(|g| g.root_id == menu.root_id)
                    .map(|g| g.base);
                if let Some(base_agent) = base {
                    self.store.update(cx, |store, cx| {
                        let _ = store.create_profile(&base_agent, &profile_name, cx);
                    });
                }
            }
            ProfileMenuMode::RenameProfile { target_id } => {
                self.store.update(cx, |store, cx| {
                    store.rename_profile(&target_id, &profile_name, cx);
                });
            }
            ProfileMenuMode::List => {}
        }
        cx.notify();
    }

    /// Opens an existing running session in this panel.
    pub fn open_session(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.sessions_popover = None;
        if let Some(session) = self.store.read(cx).get(id) {
            let focus = session.chat.read(cx).input_focus_handle(cx);
            window.focus(&focus, cx);
            self.active_session = Some(id);
            self.last_selected = Some(id);
            cx.notify();
        }
    }

    /// Closes a running session in the shared store.
    pub fn close_session(&mut self, id: usize, cx: &mut Context<Self>) {
        self.context_menu = None;
        self.store
            .update(cx, |store, cx| store.close_session(id, cx));
    }

    fn open_context_menu(
        &mut self,
        session_id: usize,
        short_id: SharedString,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.context_menu = Some(SessionContextMenu {
            session_id,
            short_id,
            position,
        });
        cx.notify();
    }

    fn dismiss_context_menu(&mut self, cx: &mut Context<Self>) {
        if self.context_menu.take().is_some() {
            cx.notify();
        }
    }

    fn scrollbar_mut(&mut self, kind: SessionListKind) -> &mut AutoHideScrollbar {
        match kind {
            SessionListKind::Empty => &mut self.empty_scroll,
            SessionListKind::Popover => &mut self.popover_scroll,
        }
    }

    fn flash_scrollbar(&mut self, kind: SessionListKind, cx: &mut Context<Self>) {
        let sb = self.scrollbar_mut(kind);
        sb.visible = true;
        sb.seq = sb.seq.wrapping_add(1);
        let seq = sb.seq;
        cx.notify();
        cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(900))
                .await;
            let _ = weak.update(cx, |this, cx| {
                let sb = this.scrollbar_mut(kind);
                if sb.seq == seq {
                    sb.visible = false;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn render_avatar_with_status(
        &self,
        session_id: usize,
        dot_border: Hsla,
        streaming: bool,
    ) -> impl IntoElement {
        let dot_color = if streaming {
            v::c(v::PEACH)
        } else {
            v::c(v::MINT)
        };
        div()
            .relative()
            .w(px(48.))
            .h(px(48.))
            .flex_shrink_0()
            .when(streaming, |d| {
                d.child(render_agent_aura(format!("session-aura-{session_id}"), 48.0))
            })
            .child(
                div()
                    .w(px(48.))
                    .h(px(48.))
                    .rounded_full()
                    .overflow_hidden()
                    .bg(v::c(v::SURFACE))
                    .child(img(self.agent_avatar.clone()).w(px(48.)).h(px(48.)).rounded_full()),
            )
            .child(
                div()
                    .absolute()
                    .right(px(0.))
                    .bottom(px(0.))
                    .w(px(12.))
                    .h(px(12.))
                    .rounded_full()
                    .bg(dot_color)
                    .border_2()
                    .border_color(dot_border),
            )
    }

    fn render_sessions_box(
        &self,
        kind: SessionListKind,
        highlight_id: Option<usize>,
        scrollbar: &AutoHideScrollbar,
        border_color: gpui::Rgba,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let store = self.store.read(cx);
        let row_prefix = kind.row_prefix();
        let rows: Vec<_> = store
            .sessions()
            .iter()
            .map(|session| {
                let id = session.id;
                let selected = highlight_id == Some(id);
                let row_bg = if selected {
                    v::c(0x1C2229)
                } else {
                    v::c(v::SURFACE)
                };
                let title = session.title(cx);
                let msg_count = session.message_count(cx);
                let streaming = session.is_streaming(cx);
                let short_id = session.display_short_id(cx);
                let short_id_for_menu = short_id.clone();
                let agent_name = session.agent_name.clone();
                let profile = session.profile.clone();

                div()
                    .id((row_prefix, id))
                    .w_full()
                    .px(px(10.))
                    .py(px(8.))
                    .rounded(px(8.))
                    .bg(row_bg)
                    .hover(|s| s.bg(v::c(v::HOVER)))
                    .cursor(CursorStyle::PointingHand)
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_session(id, window, cx);
                    }))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            this.open_context_menu(id, short_id_for_menu.clone(), ev.position, cx);
                        }),
                    )
                    .child(self.render_avatar_with_status(id, row_bg, streaming))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(v::c(v::FG))
                                    .truncate()
                                    .child(title),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .text_size(px(11.))
                                    .child(div().text_color(v::c(v::MUTED)).child(agent_name))
                                    .child(
                                        div()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(v::c(v::PEACH))
                                            .child(profile),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.))
                                    .text_size(px(10.5))
                                    .text_color(v::c(v::DIM))
                                    .child(div().font(font("Menlo")).child(short_id))
                                    .child(format!("{msg_count} blocks")),
                            ),
                    )
            })
            .collect();

        let scroll_for_canvas = scrollbar.handle.clone();
        let show_scrollbar = scrollbar.visible;
        div()
            .relative()
            .w_full()
            .p(px(4.))
            .rounded(px(12.))
            .bg(v::c(v::SURFACE))
            .border_1()
            .border_color(border_color)
            .child(
                div()
                    .id(kind.scroll_id())
                    .w_full()
                    .max_h(px(kind.max_height()))
                    .overflow_y_scroll()
                    .track_scroll(&scrollbar.handle)
                    .on_scroll(cx.listener(move |this, _, _, cx| this.flash_scrollbar(kind, cx)))
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .children(rows),
            )
            .when(show_scrollbar, |el| {
                el.child(
                    canvas(
                        |_, _, _| {},
                        move |bounds, (), window, _| {
                            let max_f = f32::from(scroll_for_canvas.max_offset().y);
                            let vp_f = f32::from(bounds.size.height);
                            if max_f <= 0.5 || vp_f <= 16.0 {
                                return;
                            }
                            let cur_f =
                                (-f32::from(scroll_for_canvas.offset().y)).clamp(0.0, max_f);
                            let track_h = (vp_f - 12.0).max(12.0);
                            let thumb_h = (track_h * (vp_f / (max_f + vp_f))).clamp(20.0, track_h);
                            let max_travel = (track_h - thumb_h).max(0.0);
                            let top_off = (cur_f / max_f).clamp(0.0, 1.0) * max_travel;
                            let thumb_bounds = Bounds::new(
                                gpui::point(
                                    bounds.right() - px(6.),
                                    bounds.top() + px(6. + top_off),
                                ),
                                size(px(3.5), px(thumb_h)),
                            );
                            window.paint_quad(quad(
                                thumb_bounds,
                                Corners::all(px(2.)),
                                v::c(0x3A3A42),
                                Edges::default(),
                                gpui::transparent_black(),
                                BorderStyle::default(),
                            ));
                        },
                    )
                    .absolute()
                    .inset_0(),
                )
            })
    }

    fn render_running_sessions(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let count = self.store.read(cx).sessions().len();
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .px(px(2.))
                    .text_size(px(10.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(v::c(v::DIM))
                    .child(format!("RUNNING ({count})")),
            )
            .child(self.render_sessions_box(
                SessionListKind::Empty,
                self.last_selected,
                &self.empty_scroll,
                v::c(v::BORDER).into(),
                cx,
            ))
    }

    fn render_agent_card(
        &self,
        id: &'static str,
        title: &'static str,
        subtitle: &'static str,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        div()
            .id(id)
            .w_full()
            .px(px(14.))
            .py(px(12.))
            .rounded(px(14.))
            .bg(v::c(v::SURFACE))
            .border_1()
            .border_color(v::c(v::BORDER))
            .hover(|s| s.bg(v::c(v::HOVER)).border_color(v::c(0x363636)))
            .cursor(CursorStyle::PointingHand)
            .flex()
            .items_center()
            .gap(px(12.))
            .on_click(cx.listener(|this, _, window, cx| {
                this.launch_mock_agent(window, cx);
            }))
            .child(
                div()
                    .w(px(46.))
                    .h(px(46.))
                    .rounded_full()
                    .overflow_hidden()
                    .flex_shrink_0()
                    .bg(v::c(v::CONTROL))
                    .child(img(self.agent_avatar.clone()).w(px(46.)).h(px(46.)).rounded_full()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap(px(4.))
                    .child(
                        div()
                            .w_full()
                            .text_size(px(14.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(v::c(v::FG))
                            .truncate()
                            .child(title),
                    )
                    .child(
                        div()
                            .w_full()
                            .text_size(px(11.5))
                            .text_color(v::c(v::MUTED))
                            .truncate()
                            .child(subtitle),
                    ),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .text_size(px(15.))
                    .text_color(v::c(v::DIM))
                    .child("›"),
            )
    }

    fn render_context_menu(
        &self,
        menu: &SessionContextMenu,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let session_id = menu.session_id;
        let short_id = menu.short_id.clone();
        let position = menu.position;

        div()
            .id("agent-session-context-backdrop")
            .absolute()
            .inset_0()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.dismiss_context_menu(cx)),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _, _, cx| this.dismiss_context_menu(cx)),
            )
            .child(deferred(
                anchored().position(position).child(
                    div()
                        .id("agent-session-context-menu")
                        .w(px(168.))
                        .p(px(4.))
                        .rounded(px(8.))
                        .bg(v::c(v::SURFACE))
                        .border_1()
                        .border_color(v::c(v::BORDER))
                        .shadow_md()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                        .child(
                            div()
                                .id("ctx-copy-session-id")
                                .w_full()
                                .px(px(8.))
                                .py(px(6.))
                                .rounded(px(5.))
                                .text_size(px(12.))
                                .text_color(v::c(v::FG))
                                .hover(|s| s.bg(v::c(v::HOVER)))
                                .cursor(CursorStyle::PointingHand)
                                .child("Copy Session ID")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        short_id.to_string(),
                                    ));
                                    this.dismiss_context_menu(cx);
                                })),
                        )
                        .child(
                            div()
                                .id("ctx-close-session")
                                .w_full()
                                .px(px(8.))
                                .py(px(6.))
                                .rounded(px(5.))
                                .text_size(px(12.))
                                .text_color(v::c(v::RED))
                                .hover(|s| s.bg(v::c(v::HOVER)))
                                .cursor(CursorStyle::PointingHand)
                                .child("Close Session")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.close_session(session_id, cx);
                                })),
                        ),
                ),
            ))
    }

    fn render_sessions_popover(
        &self,
        anchor: Point<Pixels>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        div()
            .id("sessions-popover-backdrop")
            .absolute()
            .inset_0()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.close_sessions_popover(cx)),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _, _, cx| this.close_sessions_popover(cx)),
            )
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .child(deferred(
                anchored()
                    .anchor(Anchor::TopLeft)
                    .position(anchor)
                    .snap_to_window_with_margin(px(8.))
                    .child(
                        div()
                            .id("sessions-popover-card")
                            .w(px(330.))
                            .rounded(px(12.))
                            .shadow_md()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                            .on_scroll(|_, _, cx| cx.stop_propagation())
                            .child(self.render_sessions_box(
                                SessionListKind::Popover,
                                self.active_session,
                                &self.popover_scroll,
                                v::c(0x303030).into(),
                                cx,
                            )),
                    ),
            ))
    }

    fn render_agent_group_card(
        &self,
        ix: usize,
        group: AgentGroup,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let name = SharedString::from(group.base.name.clone());
        let profile_label = SharedString::from(group.selected.profile_display_name());
        let root_id_for_pill = group.root_id.clone();
        let selected_for_launch = group.selected.clone();
        let pill_bounds = Rc::new(Cell::new(Bounds::default()));
        let pill_bounds_canvas = Rc::clone(&pill_bounds);
        let pill_bounds_click = Rc::clone(&pill_bounds);
        let work_bounds = Rc::new(Cell::new(Bounds::default()));
        let work_bounds_canvas = Rc::clone(&work_bounds);
        let work_bounds_click = Rc::clone(&work_bounds);
        let store_ref = self.store.read(cx);
        let has_worktrees = !store_ref.worktrees().is_empty();
        let is_new_worktree = matches!(store_ref.work_in_target(), Some(WorkInTarget::NewWorktree));
        let work_in_label = SharedString::from(format!("Work in: {}", store_ref.work_in_label()));

        div()
            .id(("installed-agent-card", ix))
            .w_full()
            .px(px(14.))
            .py(px(12.))
            .rounded(px(14.))
            .bg(v::c(v::SURFACE))
            .border_1()
            .border_color(v::c(v::BORDER))
            .hover(|s| s.bg(v::c(v::HOVER)).border_color(v::c(0x363636)))
            .cursor(CursorStyle::PointingHand)
            .flex()
            .items_center()
            .gap(px(12.))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.launch_acp_agent(&selected_for_launch, window, cx);
            }))
            .child(
                div()
                    .w(px(46.))
                    .h(px(46.))
                    .rounded_full()
                    .overflow_hidden()
                    .flex_shrink_0()
                    .bg(v::c(v::CONTROL))
                    .child(img(self.agent_avatar.clone()).w(px(46.)).h(px(46.)).rounded_full()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap(px(4.))
                    .child(
                        div()
                            .w_full()
                            .text_size(px(14.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(v::c(v::FG))
                            .truncate()
                            .child(name),
                    )
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .ml(px(-6.))
                            .flex()
                            .flex_row()
                            .flex_wrap()
                            .items_center()
                            .gap_x(px(4.))
                            .gap_y(px(2.))
                            .child(
                                div()
                                    .id(("agent-profile-pill", ix))
                                    .relative()
                                    .px(px(6.))
                                    .py(px(2.5))
                                    .rounded(px(6.))
                                    .hover(|s| s.bg(v::c(0x2A2A2A)).text_color(v::c(v::FG)))
                                    .cursor(CursorStyle::PointingHand)
                                    .flex()
                                    .items_center()
                                    .gap(px(5.))
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(v::c(v::MUTED))
                                    .child(
                                        canvas(
                                            move |bounds, _, _| {
                                                pill_bounds_canvas.set(bounds);
                                            },
                                            |_, _, _, _| {},
                                        )
                                        .absolute()
                                        .inset_0(),
                                    )
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation();
                                    })
                                    .on_click(cx.listener(
                                        move |this, ev: &gpui::ClickEvent, _, cx| {
                                            cx.stop_propagation();
                                            let b = pill_bounds_click.get();
                                            let anchor = if b.size.width > px(0.) {
                                                Point::new(b.origin.x, b.bottom() + px(4.))
                                            } else {
                                                Point::new(
                                                    ev.position().x,
                                                    ev.position().y + px(10.),
                                                )
                                            };
                                            this.open_profile_menu(
                                                root_id_for_pill.clone(),
                                                anchor,
                                                cx,
                                            );
                                        },
                                    ))
                                    .child(img(self.person_icon.clone()).w(px(12.)).h(px(12.)))
                                    .child(profile_label)
                                    .child(
                                        img(self.chevron_down_icon.clone()).w(px(10.)).h(px(10.)),
                                    ),
                            )
                            .when(has_worktrees, |row| {
                                row.child(
                                    div()
                                        .id(("agent-work-in-pill", ix))
                                        .relative()
                                        .px(px(6.))
                                        .py(px(2.5))
                                        .rounded(px(6.))
                                        .when(is_new_worktree, |d| {
                                            d.bg(v::c(v::PEACH).opacity(0.12))
                                        })
                                        .hover(|s| s.bg(v::c(0x2A2A2A)).text_color(v::c(v::FG)))
                                        .cursor(CursorStyle::PointingHand)
                                        .flex()
                                        .items_center()
                                        .gap(px(4.))
                                        .text_size(px(11.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(if is_new_worktree {
                                            v::c(v::PEACH)
                                        } else {
                                            v::c(v::MUTED)
                                        })
                                        .child(
                                            canvas(
                                                move |bounds, _, _| {
                                                    work_bounds_canvas.set(bounds);
                                                },
                                                |_, _, _, _| {},
                                            )
                                            .absolute()
                                            .inset_0(),
                                        )
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation();
                                        })
                                        .on_click(cx.listener(
                                            move |this, ev: &gpui::ClickEvent, window, cx| {
                                                cx.stop_propagation();
                                                let b = work_bounds_click.get();
                                                let anchor = if b.size.width > px(0.) {
                                                    Point::new(
                                                        (b.center().x - px(138.)).max(px(8.)),
                                                        b.bottom() + px(6.),
                                                    )
                                                } else {
                                                    Point::new(
                                                        (ev.position().x - px(138.)).max(px(8.)),
                                                        ev.position().y + px(10.),
                                                    )
                                                };
                                                this.open_work_in_menu(anchor, window, cx);
                                            },
                                        ))
                                        .child(work_in_label)
                                        .child(
                                            img(self.chevron_down_icon.clone())
                                                .w(px(10.))
                                                .h(px(10.)),
                                        ),
                                )
                            }),
                    ),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .text_size(px(16.))
                    .text_color(v::c(v::DIM))
                    .child("›"),
            )
    }

    fn flash_work_in_scrollbar(&mut self, cx: &mut Context<Self>) {
        self.work_in_scroll.visible = true;
        self.work_in_scroll.seq = self.work_in_scroll.seq.wrapping_add(1);
        let seq = self.work_in_scroll.seq;
        cx.notify();
        cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(900))
                .await;
            let _ = weak.update(cx, |this, cx| {
                if this.work_in_scroll.seq == seq {
                    this.work_in_scroll.visible = false;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn open_work_in_menu(
        &mut self,
        anchor: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.profile_menu = None;
        self.context_menu = None;
        self.work_in_menu = Some(anchor);
        self.work_in_filter
            .update(cx, |input, cx| input.set_value("", cx));
        if self.store.read(cx).worktrees().len() > 5 {
            let focus = self.work_in_filter.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
        }
        cx.notify();
    }

    fn render_work_in_menu(&self, anchor: Point<Pixels>, cx: &mut Context<Self>) -> impl IntoElement {
        let store = self.store.read(cx);
        let repo_name = if store.repo_name().is_empty() {
            "Project".to_string()
        } else {
            store.repo_name().to_string()
        };
        let query = self
            .work_in_filter
            .read(cx)
            .value()
            .trim()
            .to_ascii_lowercase();
        let all_worktrees = store.worktrees().to_vec();
        let show_filter = all_worktrees.len() > 5;
        let filtered: Vec<WorktreeOption> = all_worktrees
            .into_iter()
            .filter(|w| {
                query.is_empty()
                    || w.branch.to_ascii_lowercase().contains(&query)
                    || w.path.to_string_lossy().to_ascii_lowercase().contains(&query)
            })
            .collect();
        let current_target = store.work_in_target().cloned();
        let is_new_selected = matches!(current_target, Some(WorkInTarget::NewWorktree));
        let home = std::env::var("HOME").ok();

        div()
            .id("work-in-menu-backdrop")
            .absolute()
            .inset_0()
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.work_in_menu = None;
                    cx.notify();
                }),
            )
            .child(deferred(
                anchored()
                    .anchor(Anchor::TopLeft)
                    .position(anchor)
                    .snap_to_window_with_margin(px(8.))
                    .child(
                        div()
                            .id("work-in-menu-card")
                            .w(px(276.))
                            .p(px(6.))
                            .rounded(px(10.))
                            .bg(v::c(0x181818))
                            .border_1()
                            .border_color(v::c(0x303030))
                            .shadow_lg()
                            .flex()
                            .flex_col()
                            .gap(px(5.))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .px(px(6.))
                            .pt(px(2.))
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(v::c(v::MUTED))
                                    .truncate()
                                    .child(repo_name),
                            )
                            .child(
                                div()
                                    .text_size(px(10.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(v::c(v::DIM))
                                    .child("Work in"),
                            ),
                    )
                    .when(show_filter, |card| {
                        card.child(
                            div()
                                .w_full()
                                .h(px(28.))
                                .px(px(8.))
                                .rounded(px(6.))
                                .bg(v::c(v::CONTROL))
                                .border_1()
                                .border_color(v::c(v::BORDER))
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .child(img(self.search_icon.clone()).w(px(11.)).h(px(11.)))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .child(self.work_in_filter.clone()),
                                ),
                        )
                    })
                    .child(
                        div()
                            .relative()
                            .w_full()
                            .child(
                                div()
                                    .id("work-in-scroll")
                                    .w_full()
                                    .max_h(px(176.))
                                    .overflow_y_scroll()
                                    .track_scroll(&self.work_in_scroll.handle)
                                    .on_scroll(cx.listener(|this, _, _, cx| {
                                        this.flash_work_in_scrollbar(cx);
                                    }))
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.))
                                    .children(filtered.into_iter().enumerate().map(|(ix, wt)| {
                                        let is_selected = matches!(
                                            &current_target,
                                            Some(WorkInTarget::Existing(p)) if *p == wt.path
                                        );
                                        let raw_path = wt.path.to_string_lossy().to_string();
                                        let display_path = if let Some(ref h) = home
                                            && let Some(rest) = raw_path.strip_prefix(h)
                                        {
                                            format!("~{rest}")
                                        } else {
                                            raw_path
                                        };
                                        let wt_path = wt.path.clone();

                                        div()
                                            .id(("work-in-row", ix))
                                            .w_full()
                                            .px(px(8.))
                                            .py(px(4.))
                                            .rounded(px(6.))
                                            .when(is_selected, |d| d.bg(v::c(v::CONTROL)))
                                            .hover(|s| s.bg(v::c(v::HOVER)))
                                            .cursor(CursorStyle::PointingHand)
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .gap(px(8.))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                let path = wt_path.clone();
                                                this.store.update(cx, |store, cx| {
                                                    store.set_work_in(
                                                        Some(WorkInTarget::Existing(path)),
                                                        cx,
                                                    );
                                                });
                                                this.work_in_menu = None;
                                                cx.notify();
                                            }))
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .flex()
                                                    .flex_col()
                                                    .child(
                                                        div()
                                                            .text_size(px(12.))
                                                            .font_weight(if is_selected {
                                                                FontWeight::SEMIBOLD
                                                            } else {
                                                                FontWeight::NORMAL
                                                            })
                                                            .text_color(v::c(v::FG))
                                                            .truncate()
                                                            .child(wt.branch),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_size(px(10.))
                                                            .text_color(v::c(v::DIM))
                                                            .truncate()
                                                            .child(display_path),
                                                    ),
                                            )
                                            .when(is_selected, |row| {
                                                row.child(
                                                    div()
                                                        .text_size(px(11.))
                                                        .font_weight(FontWeight::BOLD)
                                                        .text_color(v::c(v::PEACH))
                                                        .child("✓"),
                                                )
                                            })
                                    })),
                            )
                            .when(self.work_in_scroll.visible, |el| {
                                let scroll_for_canvas = self.work_in_scroll.handle.clone();
                                el.child(
                                    canvas(
                                        |_, _, _| {},
                                        move |bounds, (), window, _| {
                                            let max_f =
                                                f32::from(scroll_for_canvas.max_offset().y);
                                            let vp_f = f32::from(bounds.size.height);
                                            if max_f <= 0.5 || vp_f <= 16.0 {
                                                return;
                                            }
                                            let cur_f = (-f32::from(scroll_for_canvas.offset().y))
                                                .clamp(0.0, max_f);
                                            let track_h = (vp_f - 8.0).max(12.0);
                                            let thumb_h = (track_h * (vp_f / (max_f + vp_f)))
                                                .clamp(24.0, track_h);
                                            let max_travel = (track_h - thumb_h).max(0.0);
                                            let top_off =
                                                (cur_f / max_f).clamp(0.0, 1.0) * max_travel;
                                            let thumb_bounds = gpui::Bounds::new(
                                                gpui::point(
                                                    bounds.right() - px(5.0),
                                                    bounds.top() + px(4.0 + top_off),
                                                ),
                                                gpui::size(px(3.5), px(thumb_h)),
                                            );
                                            window.paint_quad(gpui::quad(
                                                thumb_bounds,
                                                gpui::Corners::all(px(1.75)),
                                                gpui::hsla(0.0, 0.0, 0.75, 0.35),
                                                gpui::Edges::default(),
                                                gpui::transparent_black(),
                                                gpui::BorderStyle::default(),
                                            ));
                                        },
                                    )
                                    .absolute()
                                    .inset_0(),
                                )
                            }),
                    )
                    .child(div().w_full().h(px(1.)).bg(v::c(v::BORDER)))
                    .child(
                        div()
                            .id("work-in-new-worktree")
                            .w_full()
                            .px(px(8.))
                            .py(px(6.))
                            .rounded(px(7.))
                            .bg(if is_new_selected {
                                v::c(v::PEACH).opacity(0.12)
                            } else {
                                v::c(v::CONTROL)
                            })
                            .hover(|s| s.bg(v::c(v::HOVER)))
                            .cursor(CursorStyle::PointingHand)
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.store.update(cx, |store, cx| {
                                    store.set_work_in(Some(WorkInTarget::NewWorktree), cx);
                                });
                                this.work_in_menu = None;
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(v::c(v::FG))
                                            .child("Work in a New Worktree"),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(10.5))
                                            .text_color(v::c(v::MUTED))
                                            .child("Keeps your checkout untouched"),
                                    ),
                            )
                            .when(is_new_selected, |row| {
                                row.child(
                                    div()
                                        .text_size(px(11.))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(v::c(v::PEACH))
                                        .child("✓"),
                                )
                            }),
                    ),
                    ),
            ))
    }

    fn render_profile_menu(
        &self,
        menu: &ProfileMenuState,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let Some(group) = self
            .store
            .read(cx)
            .agent_groups()
            .into_iter()
            .find(|g| g.root_id == menu.root_id)
        else {
            return div().into_any_element();
        };

        let anchor = menu.anchor;
        let selected_id = group.selected.id.clone();
        let selected_profile_name = group.selected.profile_display_name();
        let selected_is_default = group.selected.is_default_profile();
        let root_id = group.root_id.clone();
        let is_editing = menu.mode != ProfileMenuMode::List;
        let edit_title = match &menu.mode {
            ProfileMenuMode::NewProfile => "New Profile",
            ProfileMenuMode::RenameProfile { .. } => "Rename Profile",
            ProfileMenuMode::List => "Account Profiles",
        };
        let profile_input = self.profile_name_input.clone();

        div()
            .id("profile-menu-backdrop")
            .absolute()
            .inset_0()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.close_profile_menu(cx)),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _, _, cx| this.close_profile_menu(cx)),
            )
            .child(deferred(
                anchored()
                    .anchor(Anchor::TopLeft)
                    .position(anchor)
                    .snap_to_window_with_margin(px(8.))
                    .child(
                        div()
                            .id("profile-menu-card")
                            .w(px(230.))
                            .p(px(6.))
                            .rounded(px(10.))
                            .bg(v::c(0x181818))
                            .border_1()
                            .border_color(v::c(0x303030))
                            .shadow_md()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .child(
                                div()
                                    .px(px(8.))
                                    .py(px(4.))
                                    .text_size(px(11.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(v::c(v::DIM))
                                    .child(edit_title),
                            )
                            .when(is_editing, |d| {
                                d.child(
                                    div()
                                        .px(px(6.))
                                        .py(px(4.))
                                        .flex()
                                        .flex_col()
                                        .gap(px(6.))
                                        .child(
                                            div()
                                                .px(px(8.))
                                                .py(px(5.))
                                                .rounded(px(6.))
                                                .bg(v::c(v::SURFACE))
                                                .border_1()
                                                .border_color(v::c(v::BORDER))
                                                .child(profile_input),
                                        )
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .justify_end()
                                                .gap(px(6.))
                                                .child(
                                                    div()
                                                        .id("profile-edit-cancel")
                                                        .px(px(8.))
                                                        .py(px(4.))
                                                        .rounded(px(5.))
                                                        .bg(v::c(v::CONTROL))
                                                        .hover(|s| s.bg(v::c(v::HOVER)))
                                                        .text_size(px(11.5))
                                                        .text_color(v::c(v::MUTED))
                                                        .cursor(CursorStyle::PointingHand)
                                                        .on_click(cx.listener(|this, _, _, cx| {
                                                            this.close_profile_menu(cx);
                                                        }))
                                                        .child("Cancel"),
                                                )
                                                .child(
                                                    div()
                                                        .id("profile-edit-save")
                                                        .px(px(9.))
                                                        .py(px(4.))
                                                        .rounded(px(5.))
                                                        .bg(v::c(v::PEACH))
                                                        .text_size(px(11.5))
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .text_color(v::c(v::BG))
                                                        .cursor(CursorStyle::PointingHand)
                                                        .on_click(cx.listener(|this, _, _, cx| {
                                                            this.submit_new_profile(cx);
                                                        }))
                                                        .child("Save"),
                                                ),
                                        ),
                                )
                            })
                            .when(!is_editing, |d| {
                                let profile_rows = group.profiles.iter().enumerate().map(|(ix, p)| {
                                    let is_selected = p.id == selected_id;
                                    let label = SharedString::from(p.profile_display_name());
                                    let p_id = p.id.clone();
                                    let r_id = root_id.clone();
                                    div()
                                        .id(("profile-menu-item", ix))
                                        .w_full()
                                        .px(px(8.))
                                        .py(px(5.))
                                        .rounded(px(6.))
                                        .hover(|s| s.bg(v::c(v::HOVER)))
                                        .cursor(CursorStyle::PointingHand)
                                        .flex()
                                        .items_center()
                                        .gap(px(6.))
                                        .text_size(px(12.5))
                                        .text_color(v::c(v::FG))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.store.update(cx, |store, cx| {
                                                store.select_profile(&r_id, &p_id, cx);
                                            });
                                            this.close_profile_menu(cx);
                                        }))
                                        .child(
                                            div()
                                                .w(px(12.))
                                                .text_size(px(11.5))
                                                .text_color(v::c(v::PEACH))
                                                .child(if is_selected { "✓" } else { "" }),
                                        )
                                        .child(div().truncate().child(label))
                                });

                                let target_id_rename = selected_id.clone();
                                let current_name_rename = selected_profile_name.clone();
                                let target_id_delete = selected_id.clone();
                                let delete_label = SharedString::from(format!(
                                    "Delete Profile \"{}\"…",
                                    selected_profile_name
                                ));

                                d.children(profile_rows)
                                    .child(div().my(px(4.)).h(px(1.)).bg(v::c(v::BORDER)))
                                    .child(
                                        div()
                                            .id("profile-menu-new")
                                            .w_full()
                                            .px(px(8.))
                                            .py(px(4.))
                                            .rounded(px(6.))
                                            .hover(|s| s.bg(v::c(v::HOVER)))
                                            .cursor(CursorStyle::PointingHand)
                                            .text_size(px(12.5))
                                            .text_color(v::c(v::FG))
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.enter_new_profile_mode(window, cx);
                                            }))
                                            .child("New Profile…"),
                                    )
                                    .when(!selected_is_default, |d| {
                                        d.child(
                                            div()
                                                .id("profile-menu-rename")
                                                .w_full()
                                                .px(px(8.))
                                                .py(px(5.))
                                                .rounded(px(6.))
                                                .hover(|s| s.bg(v::c(v::HOVER)))
                                                .cursor(CursorStyle::PointingHand)
                                                .text_size(px(12.5))
                                                .text_color(v::c(v::FG))
                                                .on_click(cx.listener(move |this, _, window, cx| {
                                                    this.enter_rename_profile_mode(
                                                        target_id_rename.clone(),
                                                        current_name_rename.clone(),
                                                        window,
                                                        cx,
                                                    );
                                                }))
                                                .child("Rename Profile…"),
                                        )
                                        .child(
                                            div()
                                                .id("profile-menu-delete")
                                                .w_full()
                                                .px(px(8.))
                                                .py(px(5.))
                                                .rounded(px(6.))
                                                .hover(|s| s.bg(v::c(v::HOVER)))
                                                .cursor(CursorStyle::PointingHand)
                                                .text_size(px(12.5))
                                                .text_color(v::c(v::RED))
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.store.update(cx, |store, cx| {
                                                        store.remove_agent(&target_id_delete, cx);
                                                    });
                                                    this.close_profile_menu(cx);
                                                }))
                                                .child(delete_label),
                                        )
                                    })
                            }),
                    ),
            ))
            .into_any_element()
    }

    fn render_registry(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let store = self.store.read(cx);
        let is_loading = store.registry_loading;
        let error_msg = store.registry_error.clone();
        let installing_id = store.installing_agent_id.clone();
        let install_progress = store.install_progress;
        let query = if self.registry_search_open {
            self.registry_search
                .read(cx)
                .value()
                .trim()
                .to_ascii_lowercase()
        } else {
            String::new()
        };

        let total_count = store.registry_agents().len();
        let filtered: Vec<_> = store
            .registry_agents()
            .iter()
            .filter(|entry| {
                if query.is_empty() {
                    return true;
                }
                entry.name.to_ascii_lowercase().contains(&query)
                    || entry.id.to_ascii_lowercase().contains(&query)
                    || entry.description.to_ascii_lowercase().contains(&query)
                    || entry
                        .authors
                        .as_ref()
                        .is_some_and(|a| a.iter().any(|s| s.to_ascii_lowercase().contains(&query)))
            })
            .cloned()
            .collect();

        let installed_ids: Vec<String> = store
            .installed_agents()
            .iter()
            .map(|a| a.id.clone())
            .collect();
        let installed_count = installed_ids.len();
        let installed_map = store.installed_agents().to_vec();
        let count_label = SharedString::from(format!("{installed_count}/{total_count}"));
        let search_open = self.registry_search_open;

        div()
            .relative()
            .size_full()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .bg(v::c(v::BG))
            .flex()
            .flex_col()
            .child(
                div()
                    .w_full()
                    .px(px(14.))
                    .py(px(10.))
                    .border_b_1()
                    .border_color(v::c(v::BORDER))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .id("registry-back-btn")
                            .px(px(8.))
                            .py(px(4.))
                            .rounded(px(6.))
                            .hover(|s| s.bg(v::c(v::HOVER)))
                            .cursor(CursorStyle::PointingHand)
                            .text_size(px(12.))
                            .text_color(v::c(v::MUTED))
                            .on_click(cx.listener(|this, _, _, cx| this.close_registry(cx)))
                            .child("‹ Back"),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(v::c(v::FG))
                                    .child("ACP Registry"),
                            )
                            .child(
                                div()
                                    .px(px(6.))
                                    .py(px(1.))
                                    .rounded_full()
                                    .bg(v::c(v::CONTROL))
                                    .text_size(px(11.))
                                    .text_color(v::c(v::MUTED))
                                    .child(count_label),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.))
                            .child(
                                div()
                                    .id("registry-search-toggle")
                                    .w(px(26.))
                                    .h(px(26.))
                                    .rounded(px(7.))
                                    .bg(if search_open {
                                        v::c(0x2B2016)
                                    } else {
                                        gpui::transparent_black()
                                    })
                                    .hover(|s| {
                                        s.bg(if search_open {
                                            v::c(0x36281C)
                                        } else {
                                            v::c(v::HOVER)
                                        })
                                    })
                                    .cursor(CursorStyle::PointingHand)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.toggle_registry_search(window, cx);
                                    }))
                                    .child(
                                        img(if search_open {
                                            self.search_icon_active.clone()
                                        } else {
                                            self.search_icon.clone()
                                        })
                                        .w(px(14.))
                                        .h(px(14.)),
                                    ),
                            )
                            .child(
                                div()
                                    .id("registry-refresh-btn")
                                    .w(px(26.))
                                    .h(px(26.))
                                    .rounded(px(7.))
                                    .hover(|s| s.bg(v::c(v::HOVER)))
                                    .cursor(if is_loading {
                                        CursorStyle::Arrow
                                    } else {
                                        CursorStyle::PointingHand
                                    })
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if !is_loading {
                                            this.store.update(cx, |store, cx| {
                                                store.refresh_registry(true, cx);
                                            });
                                        }
                                    }))
                                    .child(
                                        img(self.refresh_icon.clone())
                                            .w(px(14.))
                                            .h(px(14.))
                                            .opacity(if is_loading { 0.4 } else { 1.0 }),
                                    ),
                            ),
                    ),
            )
            .when(search_open, |d| {
                d.child(
                    div()
                        .w_full()
                        .px(px(14.))
                        .py(px(8.))
                        .border_b_1()
                        .border_color(v::c(v::BORDER))
                        .child(
                            div()
                                .w_full()
                                .px(px(10.))
                                .py(px(6.))
                                .rounded(px(8.))
                                .bg(v::c(v::SURFACE))
                                .border_1()
                                .border_color(v::c(v::BORDER))
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .child(img(self.search_icon.clone()).w(px(13.)).h(px(13.)))
                                .child(div().flex_1().min_w_0().child(self.registry_search.clone())),
                        ),
                )
            })
            .when_some(error_msg, |d, err| {
                d.child(
                    div()
                        .w_full()
                        .px(px(14.))
                        .py(px(8.))
                        .bg(v::c(0x2B1618))
                        .border_b_1()
                        .border_color(v::c(0x5A2327))
                        .text_size(px(11.5))
                        .text_color(v::c(0xF38BA8))
                        .child(SharedString::from(err)),
                )
            })
            .child(
                div()
                    .id("acp-registry-scroll")
                    .track_scroll(&self.registry_scroll.handle)
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p(px(14.))
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .when(filtered.is_empty() && !is_loading, |d| {
                        d.child(
                            div()
                                .w_full()
                                .py(px(28.))
                                .text_center()
                                .text_size(px(12.))
                                .text_color(v::c(v::MUTED))
                                .child("No ACP agents found."),
                        )
                    })
                    .children(filtered.into_iter().enumerate().map(|(ix, entry)| {
                        let is_installed = installed_ids.contains(&entry.id);
                        let is_installing = installing_id.as_deref() == Some(entry.id.as_str());
                        let is_supported = entry.is_supported_on_current_platform();
                        let dist_label = entry.distribution_label();
                        let name = SharedString::from(entry.name.clone());
                        let version = SharedString::from(format!("v{}", entry.version));
                        let provider = SharedString::from(entry.provider_name());
                        let desc = SharedString::from(entry.description.clone());
                        let entry_for_install = entry.clone();
                        let installed_match =
                            installed_map.iter().find(|a| a.id == entry.id).cloned();
                        let entry_id_remove = entry.id.clone();

                        div()
                            .id(("registry-agent-row", ix))
                            .w_full()
                            .p(px(12.))
                            .rounded(px(10.))
                            .bg(v::c(v::SURFACE))
                            .border_1()
                            .border_color(v::c(v::BORDER))
                            .flex()
                            .flex_col()
                            .gap(px(6.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(8.))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .flex()
                                            .items_center()
                                            .gap(px(6.))
                                            .child(
                                                div()
                                                    .text_size(px(13.))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(v::c(v::FG))
                                                    .truncate()
                                                    .child(name),
                                            )
                                            .child(
                                                div()
                                                    .px(px(5.))
                                                    .py(px(1.))
                                                    .rounded(px(4.))
                                                    .bg(v::c(v::CONTROL))
                                                    .text_size(px(10.5))
                                                    .text_color(v::c(v::MUTED))
                                                    .child(version),
                                            )
                                            .child(
                                                div()
                                                    .px(px(5.))
                                                    .py(px(1.))
                                                    .rounded(px(4.))
                                                    .bg(v::c(v::CONTROL))
                                                    .text_size(px(10.5))
                                                    .text_color(v::c(v::DIM))
                                                    .child(dist_label),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(6.))
                                            .when(is_installed, |d| {
                                                d.child(
                                                    div()
                                                        .id(("reg-launch", ix))
                                                        .px(px(9.))
                                                        .py(px(4.))
                                                        .rounded(px(6.))
                                                        .bg(v::c(v::PEACH))
                                                        .text_color(v::c(v::BG))
                                                        .text_size(px(11.5))
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .cursor(CursorStyle::PointingHand)
                                                        .on_click(cx.listener(
                                                            move |this, _, window, cx| {
                                                                if let Some(inst) = &installed_match
                                                                {
                                                                    this.launch_acp_agent(
                                                                        inst, window, cx,
                                                                    );
                                                                }
                                                            },
                                                        ))
                                                        .child("Launch"),
                                                )
                                                .child(
                                                    div()
                                                        .id(("reg-remove", ix))
                                                        .px(px(7.))
                                                        .py(px(4.))
                                                        .rounded(px(6.))
                                                        .bg(v::c(v::CONTROL))
                                                        .hover(|s| s.bg(v::c(v::HOVER)))
                                                        .text_color(v::c(v::MUTED))
                                                        .text_size(px(11.5))
                                                        .cursor(CursorStyle::PointingHand)
                                                        .on_click(cx.listener(
                                                            move |this, _, _, cx| {
                                                                this.store.update(cx, |store, cx| {
                                                                    store.remove_agent(
                                                                        &entry_id_remove,
                                                                        cx,
                                                                    );
                                                                });
                                                            },
                                                        ))
                                                        .child("Remove"),
                                                )
                                            })
                                            .when(!is_installed && is_supported && !is_installing, |d| {
                                                d.child(
                                                    div()
                                                        .id(("reg-install", ix))
                                                        .px(px(9.))
                                                        .py(px(4.))
                                                        .rounded(px(6.))
                                                        .bg(v::c(v::PEACH))
                                                        .text_color(v::c(v::BG))
                                                        .text_size(px(11.5))
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .cursor(CursorStyle::PointingHand)
                                                        .on_click(cx.listener(
                                                            move |this, _, _, cx| {
                                                                let entry_c =
                                                                    entry_for_install.clone();
                                                                this.store.update(
                                                                    cx,
                                                                    |store, cx| {
                                                                        store
                                                                            .install_from_registry(
                                                                                entry_c, cx,
                                                                            );
                                                                    },
                                                                );
                                                            },
                                                        ))
                                                        .child("Install"),
                                                )
                                            })
                                            .when(is_installing, |d| {
                                                let pct = SharedString::from(format!(
                                                    "{:.0}%",
                                                    (install_progress * 100.0).clamp(0.0, 100.0)
                                                ));
                                                d.child(
                                                    div()
                                                        .text_size(px(11.))
                                                        .text_color(v::c(v::PEACH))
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .child(pct),
                                                )
                                                .child(
                                                    div()
                                                        .id(("reg-cancel-install", ix))
                                                        .px(px(8.))
                                                        .py(px(4.))
                                                        .rounded(px(6.))
                                                        .bg(v::c(v::CONTROL))
                                                        .hover(|s| s.bg(v::c(v::HOVER)))
                                                        .text_color(v::c(v::MUTED))
                                                        .text_size(px(11.5))
                                                        .cursor(CursorStyle::PointingHand)
                                                        .on_click(cx.listener(
                                                            |this, _, _, cx| {
                                                                this.store.update(cx, |store, cx| {
                                                                    store.cancel_install(cx);
                                                                });
                                                            },
                                                        ))
                                                        .child("Cancel"),
                                                )
                                            })
                                            .when(!is_installed && !is_supported, |d| {
                                                d.child(
                                                    div()
                                                        .px(px(8.))
                                                        .py(px(4.))
                                                        .rounded(px(6.))
                                                        .bg(v::c(v::CONTROL))
                                                        .text_color(v::c(v::DIM))
                                                        .text_size(px(11.))
                                                        .child("Unsupported"),
                                                )
                                            }),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(v::c(v::DIM))
                                    .child(provider),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(v::c(v::MUTED))
                                    .child(desc),
                            )
                            .when(is_installing, |d| {
                                let fill_frac = install_progress.clamp(0.02, 1.0);
                                d.child(
                                    div()
                                        .w_full()
                                        .h(px(3.))
                                        .mt(px(2.))
                                        .rounded_full()
                                        .overflow_hidden()
                                        .bg(v::c(v::CONTROL))
                                        .child(
                                            div()
                                                .h_full()
                                                .w(gpui::relative(fill_frac))
                                                .rounded_full()
                                                .bg(v::c(v::PEACH)),
                                        ),
                                )
                            })
                    })),
            )
    }

    fn render_empty(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let store = self.store.read(cx);
        let has_sessions = !store.sessions().is_empty();
        let groups = store.agent_groups();
        let mut installed_cards = Vec::with_capacity(groups.len());
        for (ix, group) in groups.into_iter().enumerate() {
            installed_cards.push(self.render_agent_group_card(ix, group, cx));
        }
        div()
            .relative()
            .size_full()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .bg(v::c(v::BG))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .px(px(16.))
            .py(px(20.))
            .child(
                div()
                    .w_full()
                    .max_w(px(420.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(18.))
                    .when(has_sessions, |d| d.child(self.render_running_sessions(cx)))
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap(px(5.))
                            .child(
                                div()
                                    .text_size(px(17.))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(v::c(v::FG))
                                    .child("Choose an Agent"),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(v::c(v::MUTED))
                                    .text_center()
                                    .child(
                                        "Select an AI agent to inspect diffs, write code, and run commands.",
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .flex_col()
                            .gap(px(8.))
                            .children(installed_cards)
                            .child(self.render_agent_card(
                                "agent-card-mock",
                                "Mock Agent",
                                "Default · Mock ACP v1",
                                cx,
                            ))
                            .child(
                                div()
                                    .id("open-acp-registry-btn")
                                    .w_full()
                                    .mt(px(4.))
                                    .px(px(12.))
                                    .py(px(10.))
                                    .rounded(px(10.))
                                    .bg(v::c(v::CONTROL))
                                    .border_1()
                                    .border_color(v::c(v::BORDER))
                                    .hover(|s| s.bg(v::c(v::HOVER)))
                                    .cursor(CursorStyle::PointingHand)
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.open_registry(cx);
                                    }))
                                    .child(
                                        div()
                                            .text_size(px(12.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(v::c(v::FG))
                                            .child("Install from ACP Registry…"),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(14.))
                                            .text_color(v::c(v::DIM))
                                            .child("›"),
                                    ),
                            ),
                    ),
            )
            .when_some(self.context_menu.as_ref(), |d, menu| {
                d.child(self.render_context_menu(menu, cx))
            })
            .when_some(self.profile_menu.as_ref(), |d, menu| {
                d.child(self.render_profile_menu(menu, cx))
            })
            .when_some(self.work_in_menu, |d, anchor| {
                d.child(self.render_work_in_menu(anchor, cx))
            })
    }
}

impl Render for AgentPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(id) = self.active_session
            && let Some(session) = self.store.read(cx).get(id)
        {
            return div()
                .relative()
                .size_full()
                .min_w_0()
                .min_h_0()
                .overflow_hidden()
                .child(session.chat.clone())
                .when_some(self.sessions_popover, |d, anchor| {
                    d.child(self.render_sessions_popover(anchor, cx))
                })
                .when_some(self.context_menu.as_ref(), |d, menu| {
                    d.child(self.render_context_menu(menu, cx))
                })
                .into_any_element();
        }
        if self.show_registry {
            return self.render_registry(cx).into_any_element();
        }
        self.render_empty(cx).into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;

    use super::*;

    #[gpui::test]
    fn two_panels_on_one_store_can_open_different_sessions(cx: &mut TestAppContext) {
        cx.update(crate::init);

        let store = cx.new(AgentSessionStore::new);
        let (left_panel, window) = cx.add_window_view(|_, cx| AgentPanel::new(store.clone(), cx));
        let right_panel = window.update(|_, cx| cx.new(|cx| AgentPanel::new(store.clone(), cx)));

        window.update(|window, cx| {
            left_panel.update(cx, |panel, cx| panel.launch_mock_agent(window, cx));
            right_panel.update(cx, |panel, cx| panel.launch_mock_agent(window, cx));
        });

        cx.run_until_parked();

        cx.update(|cx| {
            assert_eq!(store.read(cx).sessions().len(), 2);
            let left_id = left_panel.read(cx).active_session_id();
            let right_id = right_panel.read(cx).active_session_id();
            assert!(left_id.is_some());
            assert!(right_id.is_some());
            assert_ne!(left_id, right_id);

            // Closing the left session resets only the left panel back to the picker.
            let id_to_close = left_id.expect("left session id");
            left_panel.update(cx, |panel, cx| panel.close_session(id_to_close, cx));
        });

        cx.run_until_parked();

        cx.update(|cx| {
            assert_eq!(store.read(cx).sessions().len(), 1);
            assert!(!left_panel.read(cx).is_in_session());
            assert!(right_panel.read(cx).is_in_session());
        });
    }

    #[gpui::test]
    fn header_controls_and_new_session_like_work(cx: &mut TestAppContext) {
        cx.update(crate::init);

        let store = cx.new(AgentSessionStore::new);
        let (panel, window) = cx.add_window_view(|_, cx| AgentPanel::new(store.clone(), cx));

        window.update(|window, cx| {
            panel.update(cx, |panel, cx| panel.launch_mock_agent(window, cx));
        });

        let first_id = window.update(|window, cx| {
            let id = {
                let p = panel.read(cx);
                assert!(p.render_header_selector(v::c(v::PEACH), cx).is_some());
                p.active_session_id().expect("active session")
            };
            let session = store.read(cx).get(id).expect("session");
            let chat = session.chat.clone();
            assert_eq!(
                chat.read(cx).model.context_usage.map(|u| u.percentage()),
                Some(72)
            );
            assert!(!chat.read(cx).can_send(cx));

            chat.update(cx, |chat, cx| {
                chat.input_state.update(cx, |input, cx| {
                    input.set_value("hello", cx);
                });
            });
            assert!(chat.read(cx).can_send(cx));

            chat.update(cx, |chat, cx| chat.submit_input(cx));
            assert!(chat.read(cx).model.is_streaming);
            assert_eq!(
                chat.read(cx).model.context_usage.map(|u| u.percentage()),
                Some(76)
            );

            chat.update(cx, |chat, cx| chat.cancel_turn(cx));
            assert!(!chat.read(cx).model.is_streaming);

            panel.update(cx, |panel, cx| panel.start_new_session_like(id, window, cx));
            id
        });
        cx.run_until_parked();

        cx.update(|cx| {
            assert_eq!(store.read(cx).sessions().len(), 2);
            let second_id = panel.read(cx).active_session_id().expect("second session");
            assert_ne!(first_id, second_id);
        });
    }

    #[gpui::test]
    fn restores_and_persists_profile_and_mock_config_settings(cx: &mut TestAppContext) {
        use std::sync::{Arc, Mutex};

        cx.update(crate::init);

        let saved_writes = Arc::new(Mutex::new(BTreeMap::<String, String>::new()));
        let writes_handle = Arc::clone(&saved_writes);

        let mut initial = BTreeMap::new();
        initial.insert("profile:claude-acp".to_string(), "claude-acp--work".to_string());
        initial.insert("config:mock:model".to_string(), "claude-sonnet-5.5".to_string());
        initial.insert(
            "config:mock:reasoning_effort".to_string(),
            "medium".to_string(),
        );

        let store = cx.new(|cx| {
            AgentSessionStore::new_with_settings(
                initial,
                move |key, value| {
                    if let Ok(mut guard) = writes_handle.lock() {
                        guard.insert(key.to_string(), value.to_string());
                    }
                },
                cx,
            )
        });
        let (panel, window) = cx.add_window_view(|_, cx| AgentPanel::new(store.clone(), cx));

        let session_id = window.update(|window, cx| {
            panel.update(cx, |panel, cx| panel.launch_mock_agent(window, cx));
            panel.read(cx).active_session_id().expect("mock session")
        });

        cx.update(|cx| {
            let chat = store.read(cx).get(session_id).expect("session").chat.clone();
            let model_opt = chat
                .read(cx)
                .model
                .config_options
                .iter()
                .find(|opt| opt.id == "model")
                .expect("model option");
            assert_eq!(model_opt.current_value, "claude-sonnet-5.5");

            let effort_opt = chat
                .read(cx)
                .model
                .config_options
                .iter()
                .find(|opt| opt.id == "reasoning_effort")
                .expect("reasoning_effort option");
            assert_eq!(effort_opt.current_value, "medium");

            store.update(cx, |store, cx| {
                store.select_profile("codex-acp", "codex-acp--personal", cx);
            });
        });

        cx.run_until_parked();

        let writes = saved_writes.lock().expect("lock writes");
        assert_eq!(
            writes.get("profile:codex-acp").map(String::as_str),
            Some("codex-acp--personal")
        );
    }
}
