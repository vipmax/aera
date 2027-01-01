use std::collections::HashSet;

use aera_remote::client::ConnectionState;
use aera_remote::protocol::profile::ProfileSyncMode;

use super::*;

const PROJECT_POPOVER_WIDTH: f32 = 440.0;

#[derive(Clone, Debug)]
pub(super) enum UnifiedRecentProject {
    Local {
        path: String,
        name: String,
    },
    Remote {
        host_id: String,
        host_name: String,
        remote_path: String,
        storage_key: String,
        name: String,
    },
}

impl UnifiedRecentProject {
    fn matches_query(&self, query_lower: &str) -> bool {
        if query_lower.is_empty() {
            return true;
        }
        match self {
            Self::Local { path, name } => {
                name.to_lowercase().contains(query_lower)
                    || path.to_lowercase().contains(query_lower)
            }
            Self::Remote {
                host_name,
                remote_path,
                name,
                ..
            } => {
                name.to_lowercase().contains(query_lower)
                    || remote_path.to_lowercase().contains(query_lower)
                    || host_name.to_lowercase().contains(query_lower)
            }
        }
    }
}

impl AeraApp {
    #[inline]
    pub(super) fn is_conversations_path(&self, path: &Path) -> bool {
        self.conversations_path
            .as_deref()
            .is_some_and(|dir| dir == path)
    }

    #[inline]
    pub(super) fn is_conversations_str(&self, path: &str) -> bool {
        self.conversations_path
            .as_deref()
            .is_some_and(|dir| dir == Path::new(path))
    }

    #[inline]
    pub(super) fn is_in_conversations(&self) -> bool {
        self.active_remote_project.is_none()
            && self
                .project_path
                .as_deref()
                .is_some_and(|p| self.is_conversations_path(p))
    }

    pub(crate) fn open_conversations(&mut self, cx: &mut Context<Self>) {
        let Some(conv_dir) = self.conversations_path.clone() else {
            return;
        };
        let Some(ensured) = crate::storage::ensure_conversations_dir(&conv_dir) else {
            self.project_popover.error = Some(format!(
                "Failed to create conversations folder: {}",
                conv_dir.display()
            ));
            cx.notify();
            return;
        };
        self.conversations_path = Some(ensured.clone());
        self.open_project(ensured, cx);
    }

    pub(super) fn current_project_name_cow(&self) -> std::borrow::Cow<'_, str> {
        if let Some(ref remote) = self.active_remote_project {
            return std::borrow::Cow::Owned(remote.display_name());
        }
        if self.is_in_conversations() {
            return std::borrow::Cow::Borrowed("Conversations");
        }
        self.project_path
            .as_deref()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy())
            .filter(|s| !s.is_empty())
            .unwrap_or(std::borrow::Cow::Borrowed("Open Project"))
    }

    pub(super) fn current_project_name(&self) -> String {
        self.current_project_name_cow().into_owned()
    }

    pub(crate) fn open_project_popover(
        &mut self,
        tab: ProjectPopoverTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.branch_popover.open = false;
        self.settings_ui.popup_open = false;
        self.projects_panel.context_menu = None;
        self.projects_panel.settings_popup = None;
        self.close_all_agent_popovers(cx);
        self.project_popover.open = true;
        self.project_popover.error = None;
        self.refresh_all_connected_remote_sessions(cx);
        self.project_popover
            .recent_filter_input
            .update(cx, |input, cx| input.set_value("", cx));
        self.project_popover.tab = tab;
        let focus = match tab {
            ProjectPopoverTab::Recent => self
                .project_popover
                .recent_filter_input
                .read(cx)
                .focus_handle(cx),
            ProjectPopoverTab::Local => self.project_popover.path_input.read(cx).focus_handle(cx),
            ProjectPopoverTab::Remote => self
                .project_popover
                .remote_path_input
                .read(cx)
                .focus_handle(cx),
        };
        window.focus(&focus, cx);
        cx.notify();
    }

    pub(crate) fn toggle_project_popover(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.project_popover.open {
            self.branch_popover.open = false;
            self.settings_ui.popup_open = false;
            self.project_popover.close();
            cx.notify();
            return;
        }
        let default_tab =
            if self.project_popover.recent_projects.is_empty() && self.remote_projects.is_empty() {
                ProjectPopoverTab::Local
            } else {
                ProjectPopoverTab::Recent
            };
        self.open_project_popover(default_tab, window, cx);
    }

    pub(super) fn close_project_popover(&mut self, cx: &mut Context<Self>) {
        if self.project_popover.open {
            self.project_popover.close();
            cx.notify();
        }
    }

    pub(super) fn browse_project_folder(&mut self, cx: &mut Context<Self>) {
        self.project_popover.close();
        cx.notify();

        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Open Project Folder".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await
                && let Some(path) = paths.into_iter().next()
            {
                let _ = this.update(cx, |app, cx| {
                    app.open_project(path, cx);
                });
            }
        })
        .detach();
    }

    pub(super) fn submit_project_path(&mut self, cx: &mut Context<Self>) {
        let raw = self
            .project_popover
            .path_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        if raw.is_empty() {
            return;
        }
        let expanded = aera_ui::expand_tilde(&raw);

        if !expanded.is_dir() {
            self.project_popover.error = Some(format!("Folder not found: {}", expanded.display()));
            cx.notify();
            return;
        }

        self.project_popover
            .path_input
            .update(cx, |input, cx| input.set_value("", cx));
        self.open_project(expanded, cx);
    }

    pub(crate) fn submit_first_filtered_recent_project(&mut self, cx: &mut Context<Self>) {
        let query_lower = self
            .project_popover
            .recent_filter_input
            .read(cx)
            .value()
            .trim()
            .to_lowercase();
        let Some(first) = self
            .unified_recent_projects(&query_lower)
            .into_iter()
            .next()
        else {
            return;
        };
        match first {
            UnifiedRecentProject::Local { path, .. } => {
                if self.is_conversations_str(&path) {
                    self.open_conversations(cx);
                } else {
                    self.open_project(PathBuf::from(path), cx);
                }
            }
            UnifiedRecentProject::Remote {
                host_id,
                remote_path,
                ..
            } => {
                self.open_remote_project(host_id, &remote_path, cx);
            }
        }
    }

    pub(super) fn open_project(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let resolved = aera_ui::canonicalize_path(&path).unwrap_or(path);
        if !resolved.is_dir() {
            self.project_popover.error = Some(format!("Not a directory: {}", resolved.display()));
            cx.notify();
            return;
        }
        aera_agent_chat::pause_active_inline_video(cx);
        self.flush_dirty_saves(cx);
        self.autosave_task = None;

        let path_str = resolved.to_string_lossy().to_string();
        self.project_popover
            .recent_projects
            .retain(|item| item != &path_str);
        self.project_popover
            .recent_projects
            .insert(0, path_str.clone());
        self.project_popover.recent_projects.truncate(20);
        self.project_popover
            .recent_project_mru
            .retain(|item| item != &path_str);
        self.project_popover.recent_project_mru.insert(0, path_str);
        self.project_popover.recent_project_mru.truncate(60);

        self.active_remote_project = None;
        self.remote_file_hashes.clear();
        self.remote_save_conflicts.clear();
        self.remote_save_in_flight.clear();
        self.project_path = Some(resolved.clone());
        self.project_popover.close();
        self.project_popover.remote_browser.reset();
        self.branch_popover.open = false;
        self.branch_popover.comparison_target = ComparisonTarget::WorkingTree;
        self.changes.search_open = false;
        self.changes
            .search_input
            .update(cx, |input, cx| input.set_value("", cx));
        self.files.search_open = false;
        self.files
            .search_input
            .update(cx, |input, cx| input.set_value("", cx));
        self.file_context_menu = None;
        self.clear_all_markdown_previews(cx);
        self.commit_diff = None;
        self.commit_diff_generation = self.commit_diff_generation.wrapping_add(1);
        self.history.reset();
        self.history.search_open = false;
        self.history
            .search_input
            .update(cx, |input, cx| input.set_value("", cx));
        self.files.manually_opened.clear();
        self.set_files_root(Some(resolved.clone()), cx);

        let new_repo_root = crate::git::find_repo_root(&resolved);
        self.set_repo_root(new_repo_root.clone());
        self.remote_git_probed_target = None;
        self.repo_generation = self.repo_generation.wrapping_add(1);
        let generation = self.repo_generation;
        self.repo_watcher = None;
        self.watcher_task = None;

        let local_repo_name = self.current_project_name();
        self.agent_store.update(cx, |store, cx| {
            store.set_remote_project(None, local_repo_name, cx);
        });
        self.sync_agent_store_project_backends(cx);
        self.sync_open_terminals_target(cx);

        self.changes.git_files.clear();
        let mut next_mb = MultiBuffer::new();
        next_mb.base_directory = Some(resolved.clone());
        self.multi_buffer = Arc::new(next_mb);
        self.reset_editor_display_maps(cx);

        if let Some(root) = new_repo_root.clone() {
            let root_clone = root.clone();
            cx.spawn(async move |this, cx| {
                let (snapshot, meta) = cx
                    .background_executor()
                    .spawn(async move {
                        (
                            crate::git::load_repo_snapshot(&root_clone),
                            crate::git::load_branch_metadata(&root_clone),
                        )
                    })
                    .await;
                let _ = this.update(cx, |app, cx| {
                    if app.repo_generation != generation {
                        return;
                    }
                    app.apply_branch_metadata(meta, cx);
                    app.apply_repo_snapshot(snapshot, cx);
                });
            })
            .detach();

            self.load_history_commits(true, cx);
        } else {
            self.apply_branch_metadata(GitBranchMetadata::default(), cx);
        }

        let watch_root = new_repo_root.unwrap_or(resolved);
        #[cfg(test)]
        let start_watcher = !self.disable_live_file_watcher;
        #[cfg(not(test))]
        let start_watcher = true;
        if start_watcher && let Some((watcher, rx)) = RepoWatcher::start(watch_root.clone()) {
            self.agent_store.update(cx, |store, cx| {
                store.set_watched_root(Some(watch_root), cx);
            });
            self.repo_watcher = Some(ProjectWatcherHandle::Local(watcher));
            self.watcher_task = Some(cx.spawn(async move |this, cx| {
                while let Ok(event) = rx.recv().await {
                    let _ = this.update(cx, |app, cx| {
                        app.handle_repo_watch_event(event, cx);
                    });
                }
            }));
        } else {
            self.agent_store
                .update(cx, |store, cx| store.set_watched_root(None, cx));
        }

        self.persist_projects();
        self.sync_agent_store_projects(cx);
        cx.notify();
    }

    pub(super) fn remove_recent_project(&mut self, path: &str, cx: &mut Context<Self>) {
        self.project_popover
            .recent_projects
            .retain(|item| item != path);
        self.project_popover
            .recent_project_mru
            .retain(|item| item != path);
        self.persist_projects();
        self.sync_agent_store_projects(cx);
        cx.notify();
    }

    pub(super) fn persist_projects(&self) {
        let Some(db) = &self.db else {
            return;
        };
        db.save_recent_projects(self.project_popover.recent_projects.clone());
        db.save_recent_project_mru(self.project_popover.recent_project_mru.clone());
        if let Some(target) = self.active_project_target() {
            db.save_current_project(target.storage_key());
        }
    }

    fn build_remote_project_entry(
        proj: &crate::storage::RemoteProjectRecord,
        host_names: &HashMap<&str, &str>,
    ) -> UnifiedRecentProject {
        let host_name = host_names
            .get(proj.host_id.as_str())
            .copied()
            .unwrap_or(proj.host_id.as_str())
            .to_string();
        let storage_key =
            crate::remote_acp::encode_remote_storage_key(&proj.host_id, &proj.remote_path);
        let name = crate::remote_acp::remote_path_display_name(&proj.remote_path);
        UnifiedRecentProject::Remote {
            host_id: proj.host_id.clone(),
            host_name,
            remote_path: proj.remote_path.clone(),
            storage_key,
            name,
        }
    }

    fn local_project_entry(&self, path_str: &str) -> UnifiedRecentProject {
        let name = if self.is_conversations_str(path_str) {
            "Conversations".to_string()
        } else {
            Path::new(path_str)
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| path_str.to_string())
        };
        UnifiedRecentProject::Local {
            path: path_str.to_string(),
            name,
        }
    }

    pub(super) fn unified_recent_projects(&self, query_lower: &str) -> Vec<UnifiedRecentProject> {
        let cap = self.project_popover.recent_projects.len() + self.remote_projects.len();
        let mut items = Vec::with_capacity(cap);
        let mut seen_keys = HashSet::with_capacity(cap);
        let local_set: HashSet<&str> = self
            .project_popover
            .recent_projects
            .iter()
            .map(String::as_str)
            .collect();
        let remote_map: HashMap<(&str, &str), _> = self
            .remote_projects
            .iter()
            .map(|p| ((p.host_id.as_str(), p.remote_path.as_str()), p))
            .collect();
        let host_names: HashMap<&str, &str> = self
            .remote_hosts
            .iter()
            .map(|h| (h.id.as_str(), h.name.as_str()))
            .collect();

        for key in &self.project_popover.recent_project_mru {
            if let Some((host_id, remote_path)) = crate::remote_acp::parse_remote_storage_key(key) {
                if let Some(proj) = remote_map.get(&(host_id.as_str(), remote_path.as_str()))
                    && seen_keys.insert(key.clone())
                {
                    let entry = Self::build_remote_project_entry(proj, &host_names);
                    if entry.matches_query(query_lower) {
                        items.push(entry);
                    }
                }
            } else if local_set.contains(key.as_str()) && seen_keys.insert(key.clone()) {
                let entry = self.local_project_entry(key);
                if entry.matches_query(query_lower) {
                    items.push(entry);
                }
            }
        }

        for path_str in &self.project_popover.recent_projects {
            if seen_keys.insert(path_str.clone()) {
                let entry = self.local_project_entry(path_str);
                if entry.matches_query(query_lower) {
                    items.push(entry);
                }
            }
        }

        for proj in &self.remote_projects {
            let key =
                crate::remote_acp::encode_remote_storage_key(&proj.host_id, &proj.remote_path);
            if seen_keys.insert(key) {
                let entry = Self::build_remote_project_entry(proj, &host_names);
                if entry.matches_query(query_lower) {
                    items.push(entry);
                }
            }
        }

        if let Some(ref conv_path) = self.conversations_path {
            let conv_str = conv_path.to_string_lossy().into_owned();
            if seen_keys.insert(conv_str.clone()) {
                let entry = self.local_project_entry(&conv_str);
                if entry.matches_query(query_lower) {
                    items.push(entry);
                }
            }
        }

        items
    }

    fn total_recent_projects_count(&self) -> usize {
        let extra_conv = usize::from(self.conversations_path.as_deref().is_some_and(|dir| {
            !self
                .project_popover
                .recent_projects
                .iter()
                .any(|p| Path::new(p) == dir)
        }));
        self.project_popover.recent_projects.len() + self.remote_projects.len() + extra_conv
    }

    pub(crate) fn sync_agent_store_projects(&self, cx: &mut Context<Self>) {
        let active_key = if let Some(ref remote) = self.active_remote_project {
            Some(remote.storage_key())
        } else {
            self.project_path
                .as_ref()
                .map(|p| p.to_string_lossy().to_string())
        };
        let home = aera_ui::home_dir_string();
        let entries = self.unified_recent_projects("");
        let mut projects = Vec::with_capacity(entries.len());
        for entry in entries {
            match entry {
                UnifiedRecentProject::Local { path, name } => {
                    let subtitle = aera_ui::abbreviate_home_path(&path, home.as_deref());
                    projects.push(aera_agent_chat::ProjectOption {
                        key: path,
                        name,
                        subtitle,
                        remote_host_label: None,
                    });
                }
                UnifiedRecentProject::Remote {
                    host_name,
                    remote_path,
                    storage_key,
                    name,
                    ..
                } => {
                    projects.push(aera_agent_chat::ProjectOption {
                        key: storage_key,
                        name,
                        subtitle: remote_path,
                        remote_host_label: Some(host_name),
                    });
                }
            }
        }
        self.agent_store.update(cx, |store, cx| {
            store.set_recent_projects(active_key, projects, cx);
        });
    }

    pub(crate) fn select_agent_launch_project(&mut self, key: &str, cx: &mut Context<Self>) {
        let workspace_key = self
            .active_project_target()
            .map(|t| t.storage_key())
            .or_else(|| {
                self.project_path
                    .as_ref()
                    .map(|p| p.to_string_lossy().to_string())
            });
        if workspace_key.as_deref() == Some(key) {
            self.agent_store.update(cx, |store, cx| {
                store.clear_launch_project(cx);
            });
            return;
        }

        if let Some((host_id, remote_path)) = crate::remote_acp::parse_remote_storage_key(key) {
            let Some(host_rec) = self.remote_hosts.iter().find(|h| h.id == host_id).cloned() else {
                return;
            };
            let display_name = crate::remote_acp::remote_path_display_name(&remote_path);
            let ctx = aera_agent_chat::RemoteAgentContext {
                host_id: host_id.clone(),
                host_label: host_rec.name,
                remote_cwd: remote_path.clone(),
                storage_key: key.to_string(),
            };
            self.agent_store.update(cx, |store, cx| {
                store.set_launch_project(
                    key.to_string(),
                    display_name.clone(),
                    Some(PathBuf::from(key)),
                    Vec::new(),
                    Some(ctx),
                    cx,
                );
            });

            if let Some(client) = self.remote_registry.get_client(&host_id) {
                let remote_home = self
                    .remote_host_meta
                    .get(&host_id)
                    .and_then(|m| m.remote_home.as_deref());
                let resolved_root = expand_remote_tilde(&remote_path, remote_home);
                let host_id_bg = host_id.clone();
                let key_bg = key.to_string();
                let name_bg = display_name;
                let backend = ProjectBackend::Remote(Arc::new(RemoteProjectBackend {
                    host_id: aera_remote::protocol::rpc::RemoteHostId(host_id),
                    remote_root: resolved_root.clone(),
                    client,
                }));
                cx.spawn(async move |this, cx| {
                    let meta = backend
                        .load_branch_metadata(Path::new(&resolved_root))
                        .await;
                    let worktrees: Vec<WorktreeOption> = meta
                        .worktrees
                        .into_iter()
                        .map(|w| {
                            let raw = crate::project_backend::path_to_remote_string(&w.path);
                            let wt_key =
                                crate::remote_acp::encode_remote_storage_key(&host_id_bg, &raw);
                            WorktreeOption {
                                path: PathBuf::from(wt_key),
                                branch: w.branch,
                                is_main: w.is_main,
                            }
                        })
                        .collect();
                    let _ = this.update(cx, |app, cx| {
                        app.agent_store.update(cx, |store, cx| {
                            store.update_launch_project_worktrees(
                                &key_bg,
                                name_bg,
                                Some(PathBuf::from(&key_bg)),
                                worktrees,
                                cx,
                            );
                        });
                    });
                })
                .detach();
            } else {
                self.connect_remote_host(host_id, cx);
            }
            return;
        }

        let raw_path = PathBuf::from(key);
        let resolved = if self.is_conversations_path(&raw_path) {
            let Some(ensured) = crate::storage::ensure_conversations_dir(&raw_path) else {
                return;
            };
            self.conversations_path = Some(ensured.clone());
            ensured
        } else {
            aera_ui::canonicalize_path(&raw_path).unwrap_or(raw_path)
        };
        if !resolved.is_dir() {
            return;
        }
        let resolved_key = resolved.to_string_lossy().to_string();
        if workspace_key.as_deref() == Some(resolved_key.as_str()) {
            self.agent_store.update(cx, |store, cx| {
                store.clear_launch_project(cx);
            });
            return;
        }
        let name = if self.is_conversations_path(&resolved) {
            "Conversations".to_string()
        } else {
            resolved
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| resolved_key.clone())
        };
        let repo_root = crate::git::find_repo_root(&resolved);
        let initial_cwd = repo_root.clone().unwrap_or_else(|| resolved.clone());

        self.agent_store.update(cx, |store, cx| {
            store.set_launch_project(
                resolved_key.clone(),
                name.clone(),
                Some(initial_cwd),
                Vec::new(),
                None,
                cx,
            );
        });

        if let Some(root) = repo_root {
            let key_bg = resolved_key;
            let name_bg = name;
            cx.spawn(async move |this, cx| {
                let root_bg = root.clone();
                let meta = cx
                    .background_executor()
                    .spawn(async move { crate::git::load_branch_metadata(&root_bg) })
                    .await;
                let worktrees: Vec<WorktreeOption> = meta
                    .worktrees
                    .into_iter()
                    .map(|w| WorktreeOption {
                        path: w.path,
                        branch: w.branch,
                        is_main: w.is_main,
                    })
                    .collect();
                let _ = this.update(cx, |app, cx| {
                    app.agent_store.update(cx, |store, cx| {
                        store.update_launch_project_worktrees(
                            &key_bg,
                            name_bg,
                            Some(root),
                            worktrees,
                            cx,
                        );
                    });
                });
            })
            .detach();
        }
    }

    pub(crate) fn browse_agent_launch_project_folder(cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Select Agent Project Folder".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await
                && let Some(path) = paths.into_iter().next()
            {
                let _ = this.update(cx, |app, cx| {
                    let resolved = aera_ui::canonicalize_path(&path).unwrap_or(path);
                    if !resolved.is_dir() {
                        return;
                    }
                    let path_str = resolved.to_string_lossy().to_string();
                    app.project_popover
                        .recent_projects
                        .retain(|item| item != &path_str);
                    app.project_popover
                        .recent_projects
                        .insert(0, path_str.clone());
                    app.project_popover.recent_projects.truncate(20);
                    app.project_popover
                        .recent_project_mru
                        .retain(|item| item != &path_str);
                    app.project_popover
                        .recent_project_mru
                        .insert(0, path_str.clone());
                    app.project_popover.recent_project_mru.truncate(60);
                    if let Some(db) = &app.db {
                        db.save_recent_projects(app.project_popover.recent_projects.clone());
                        db.save_recent_project_mru(app.project_popover.recent_project_mru.clone());
                    }
                    app.sync_agent_store_projects(cx);
                    app.select_agent_launch_project(&path_str, cx);
                });
            }
        })
        .detach();
    }

    pub(super) fn render_project_popover(
        &self,
        left_inset: f32,
        top_offset: f32,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let border_color = theme.gutter_foreground.alpha(0.24);
        let scale = aera_ui::rem_scale(window);
        let vp_w = f32::from(window.viewport_size().width);
        let card_w = (PROJECT_POPOVER_WIDTH * scale).min((vp_w - 24.0).max(260.0));
        let card_left = (left_inset + 76.0 * scale)
            .min((vp_w - card_w - 12.0).max(12.0))
            .max(12.0);

        div()
            .id("project-popover-backdrop")
            .absolute()
            .top(px(top_offset))
            .left_0()
            .right_0()
            .bottom_0()
            .occlude()
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.close_project_popover(cx)),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.close_project_popover(cx);
                }),
            )
            .child(
                div()
                    .id("project-popover-card")
                    .absolute()
                    .top(px(2.0))
                    .left(px(card_left))
                    .w(px(card_w))
                    .p(px(10.0))
                    .rounded(px(10.0))
                    .bg(theme.panel_header_bg())
                    .border_1()
                    .border_color(border_color)
                    .shadow_lg()
                    .overflow_hidden()
                    .occlude()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                    .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                        cx.stop_propagation();
                        if let Some(first) = paths.paths().first()
                            && first.is_dir()
                        {
                            this.open_project(first.clone(), cx);
                        }
                    }))
                    .child(self.render_project_popover_header(cx))
                    .child(match self.project_popover.tab {
                        ProjectPopoverTab::Recent => {
                            self.render_recent_projects_tab(cx).into_any_element()
                        }
                        ProjectPopoverTab::Local => {
                            self.render_local_project_tab(cx).into_any_element()
                        }
                        ProjectPopoverTab::Remote => {
                            self.render_remote_project_tab(cx).into_any_element()
                        }
                    }),
            )
    }

    fn render_project_popover_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let active_tab = self.project_popover.tab;
        let recent_count = self.total_recent_projects_count();
        let remote_hosts_count = self.remote_hosts.len();

        let hint = match active_tab {
            ProjectPopoverTab::Recent => "Click project to switch",
            ProjectPopoverTab::Local => "Drag & drop folder anywhere",
            ProjectPopoverTab::Remote => "SSH ControlMaster + Daemon",
        };

        let tab_button =
            |id: &'static str, label: String, tab: ProjectPopoverTab, cx: &mut Context<Self>| {
                let is_active = active_tab == tab;
                div()
                    .id(id)
                    .debug_selector(move || id.to_string())
                    .flex_1()
                    .py(px(4.0))
                    .rounded(px(5.0))
                    .bg(if is_active {
                        theme.row_selected_bg()
                    } else {
                        theme.row_alt_bg()
                    })
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_xs()
                    .font_weight(if is_active {
                        gpui::FontWeight::SEMIBOLD
                    } else {
                        gpui::FontWeight::MEDIUM
                    })
                    .text_color(if is_active {
                        theme.foreground
                    } else {
                        theme.gutter_foreground
                    })
                    .cursor(CursorStyle::PointingHand)
                    .hover(move |s| {
                        if is_active {
                            s
                        } else {
                            s.text_color(theme.foreground)
                        }
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.switch_project_popover_tab(tab, window, cx);
                    }))
                    .child(label)
            };

        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .child(
                div()
                    .w_full()
                    .px(px(2.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(aera_ui::rem_px(13.0))
                            .font_weight(gpui::FontWeight::BOLD)
                            .text_color(theme.foreground)
                            .child("Projects"),
                    )
                    .child(
                        div()
                            .text_size(aera_ui::rem_px(10.0))
                            .text_color(theme.gutter_foreground.alpha(0.8))
                            .child(hint),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .p(px(2.0))
                    .rounded(px(7.0))
                    .bg(theme.row_alt_bg())
                    .gap(px(2.0))
                    .child(tab_button(
                        "project-tab-recent",
                        if recent_count > 0 {
                            format!("Recent ({recent_count})")
                        } else {
                            "Recent".to_string()
                        },
                        ProjectPopoverTab::Recent,
                        cx,
                    ))
                    .child(tab_button(
                        "project-tab-local",
                        "Local".to_string(),
                        ProjectPopoverTab::Local,
                        cx,
                    ))
                    .child(tab_button(
                        "project-tab-remote",
                        if remote_hosts_count > 0 {
                            format!("Remote ({remote_hosts_count})")
                        } else {
                            "Remote".to_string()
                        },
                        ProjectPopoverTab::Remote,
                        cx,
                    )),
            )
    }

    fn render_recent_projects_tab(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let border_color = theme.gutter_foreground.alpha(0.24);
        let raw_query = self
            .project_popover
            .recent_filter_input
            .read(cx)
            .value()
            .to_string();
        let query_lower = raw_query.trim().to_lowercase();
        let has_query = !query_lower.is_empty();
        let total_recents = self.total_recent_projects_count();

        if total_recents == 0 {
            return div()
                .w_full()
                .p(px(12.0))
                .rounded(px(7.0))
                .bg(theme.row_alt_bg())
                .flex()
                .flex_col()
                .items_center()
                .gap(px(8.0))
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.gutter_foreground)
                        .child("No recent projects yet."),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            div()
                                .id("recent-empty-open-local")
                                .px(px(9.0))
                                .py(px(4.0))
                                .rounded(px(5.0))
                                .bg(theme.accent.alpha(0.18))
                                .border_1()
                                .border_color(theme.accent.alpha(0.4))
                                .text_xs()
                                .text_color(theme.foreground)
                                .cursor(CursorStyle::PointingHand)
                                .hover(|s| s.bg(theme.accent.alpha(0.28)))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.switch_project_popover_tab(
                                        ProjectPopoverTab::Local,
                                        window,
                                        cx,
                                    );
                                }))
                                .child("+ Local Project"),
                        )
                        .child(
                            div()
                                .id("recent-empty-open-remote")
                                .px(px(9.0))
                                .py(px(4.0))
                                .rounded(px(5.0))
                                .border_1()
                                .border_color(border_color)
                                .text_xs()
                                .text_color(theme.foreground)
                                .cursor(CursorStyle::PointingHand)
                                .hover(|s| s.bg(theme.button_hover_bg()))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.switch_project_popover_tab(
                                        ProjectPopoverTab::Remote,
                                        window,
                                        cx,
                                    );
                                }))
                                .child("+ Remote Project"),
                        ),
                )
                .into_any_element();
        }

        let entries = self.unified_recent_projects(&query_lower);

        let current_local_str = if self.active_remote_project.is_none() {
            self.project_path
                .as_deref()
                .map(|p| p.to_string_lossy().to_string())
        } else {
            None
        };
        let current_remote_key = self
            .active_remote_project
            .as_ref()
            .map(crate::remote_acp::RemoteProjectTarget::storage_key);

        div()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .child(
                div()
                    .w_full()
                    .h(px(28.0))
                    .px(px(8.0))
                    .rounded(px(6.0))
                    .bg(theme.row_alt_bg())
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(crate::icons::render_icon(
                        Icon::Search,
                        12.0,
                        theme.gutter_foreground,
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(self.project_popover.recent_filter_input.clone()),
                    )
                    .when(has_query, |row| {
                        row.child(
                            div()
                                .id("recent-filter-clear")
                                .w(px(18.0))
                                .h(px(18.0))
                                .rounded(px(4.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor(CursorStyle::PointingHand)
                                .hover(|s| s.bg(theme.button_hover_bg()))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.project_popover
                                        .recent_filter_input
                                        .update(cx, |input, cx| input.set_value("", cx));
                                    cx.notify();
                                }))
                                .child(crate::icons::render_icon(
                                    Icon::Close,
                                    10.0,
                                    theme.gutter_foreground,
                                )),
                        )
                    }),
            )
            .child(if entries.is_empty() {
                div()
                    .w_full()
                    .py(px(14.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_xs()
                    .text_color(theme.gutter_foreground)
                    .child("No matching projects.")
                    .into_any_element()
            } else {
                div()
                    .relative()
                    .w_full()
                    .child(
                        div()
                            .id("recent-projects-scroll")
                            .w_full()
                            .max_h(px(280.0))
                            .overflow_y_scroll()
                            .track_scroll(&self.project_popover.scroll_handle)
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .children(entries.into_iter().enumerate().map(|(ix, entry)| {
                                self.render_unified_recent_row(
                                    ix,
                                    entry,
                                    current_local_str.as_deref(),
                                    current_remote_key.as_deref(),
                                    cx,
                                )
                            })),
                    )
                    .child(OverlayScrollbar::scroll(
                        "project-popover-scrollbar",
                        self.project_popover.scroll_handle.clone(),
                        theme.foreground.alpha(0.30).into(),
                    ))
                    .into_any_element()
            })
            .into_any_element()
    }

    fn render_unified_recent_row(
        &self,
        ix: usize,
        entry: UnifiedRecentProject,
        current_local_str: Option<&str>,
        current_remote_key: Option<&str>,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let theme = self.theme;
        match entry {
            UnifiedRecentProject::Local { path, name } => {
                let is_current = current_local_str == Some(path.as_str());
                let is_conversations = self.is_conversations_str(&path);
                let path_for_open = PathBuf::from(&path);
                let path_for_menu = path.clone();
                let key_for_menu = path.clone();
                div()
                    .id(("recent-project-row", ix))
                    .debug_selector(move || format!("recent-project-row-{ix}"))
                    .w_full()
                    .px(px(8.0))
                    .py(px(5.0))
                    .rounded(px(6.0))
                    .bg(if is_current {
                        theme.row_selected_bg()
                    } else {
                        theme.panel_header_bg()
                    })
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .cursor(CursorStyle::PointingHand)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if is_conversations {
                            this.open_conversations(cx);
                        } else {
                            this.open_project(path_for_open.clone(), cx);
                        }
                    }))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, ev: &gpui::MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            this.open_project_context_menu(
                                Arc::new(super::projects_panel::ProjectNodeKind::Local {
                                    path: path_for_menu.clone(),
                                }),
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
                            .gap(px(8.0))
                            .child(crate::icons::render_icon(
                                if is_conversations {
                                    Icon::Agent
                                } else {
                                    Icon::Files
                                },
                                14.0,
                                if is_current {
                                    theme.accent
                                } else {
                                    theme.gutter_foreground
                                },
                            ))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(theme.foreground)
                                            .overflow_hidden()
                                            .text_ellipsis()
                                            .whitespace_nowrap()
                                            .child(name),
                                    )
                                    .child(
                                        div()
                                            .text_size(aera_ui::rem_px(10.5))
                                            .text_color(theme.gutter_foreground)
                                            .overflow_hidden()
                                            .text_ellipsis()
                                            .whitespace_nowrap()
                                            .child(path),
                                    ),
                            ),
                    )
                    .into_any_element()
            }
            UnifiedRecentProject::Remote {
                host_id,
                host_name,
                remote_path,
                storage_key,
                name,
            } => {
                let is_current = current_remote_key == Some(storage_key.as_str());
                let (_, status_color, _) = self.remote_host_status_summary(&host_id);
                let is_connected = self.is_remote_host_connected(&host_id);
                let (running, needs_approval) =
                    self.project_active_session_counts(&storage_key, cx);
                let subtitle = format!("{host_name}:{remote_path}");
                let hid = host_id.clone();
                let rpath = remote_path.clone();
                let menu_kind = Arc::new(super::projects_panel::ProjectNodeKind::Remote {
                    host_id,
                    host_name: host_name.clone(),
                    remote_path,
                    storage_key: storage_key.clone(),
                    is_connected,
                });
                let key_for_menu = storage_key;

                div()
                    .id(("recent-project-row", ix))
                    .debug_selector(move || format!("recent-project-row-{ix}"))
                    .w_full()
                    .px(px(8.0))
                    .py(px(5.0))
                    .rounded(px(6.0))
                    .bg(if is_current {
                        theme.row_selected_bg()
                    } else {
                        theme.panel_header_bg()
                    })
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .cursor(CursorStyle::PointingHand)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.open_remote_project(hid.clone(), &rpath, cx);
                    }))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, ev: &gpui::MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            this.open_project_context_menu(
                                Arc::clone(&menu_kind),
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
                            .gap(px(8.0))
                            .child(crate::icons::render_icon(
                                Icon::Folder,
                                14.0,
                                if is_current {
                                    theme.accent
                                } else {
                                    theme.gutter_foreground
                                },
                            ))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(5.0))
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                                    .text_color(theme.foreground)
                                                    .overflow_hidden()
                                                    .text_ellipsis()
                                                    .whitespace_nowrap()
                                                    .child(name),
                                            )
                                            .child(
                                                div()
                                                    .flex_shrink_0()
                                                    .px(px(4.5))
                                                    .py(px(0.5))
                                                    .rounded(px(4.0))
                                                    .bg(theme.row_alt_bg())
                                                    .border_1()
                                                    .border_color(
                                                        theme.gutter_foreground.alpha(0.22),
                                                    )
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(3.5))
                                                    .child(
                                                        div()
                                                            .w(px(5.5))
                                                            .h(px(5.5))
                                                            .rounded_full()
                                                            .bg(status_color),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_size(aera_ui::rem_px(9.5))
                                                            .text_color(theme.gutter_foreground)
                                                            .child(host_name),
                                                    ),
                                            )
                                            .when(running > 0, |el| {
                                                el.child(
                                                    div()
                                                        .flex_shrink_0()
                                                        .px(px(4.0))
                                                        .rounded(px(4.0))
                                                        .bg(theme.accent.alpha(0.18))
                                                        .text_size(aera_ui::rem_px(9.5))
                                                        .text_color(theme.accent)
                                                        .child(format!("{running} agent")),
                                                )
                                            })
                                            .when(needs_approval > 0, |el| {
                                                el.child(
                                                    div()
                                                        .flex_shrink_0()
                                                        .px(px(4.0))
                                                        .rounded(px(4.0))
                                                        .bg(theme.diff_modified_gutter.alpha(0.2))
                                                        .text_size(aera_ui::rem_px(9.5))
                                                        .text_color(theme.diff_modified_gutter)
                                                        .child(format!("{needs_approval} pending")),
                                                )
                                            }),
                                    )
                                    .child(
                                        div()
                                            .text_size(aera_ui::rem_px(10.5))
                                            .text_color(theme.gutter_foreground)
                                            .overflow_hidden()
                                            .text_ellipsis()
                                            .whitespace_nowrap()
                                            .child(subtitle),
                                    ),
                            ),
                    )
                    .into_any_element()
            }
        }
    }

    fn render_local_project_tab(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let has_input = !self
            .project_popover
            .path_input
            .read(cx)
            .value()
            .trim()
            .is_empty();

        div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(
                div()
                    .px(px(2.0))
                    .text_size(aera_ui::rem_px(10.0))
                    .font_weight(gpui::FontWeight::BOLD)
                    .text_color(theme.gutter_foreground)
                    .child("OPEN LOCAL FOLDER"),
            )
            .child(
                div()
                    .w_full()
                    .h(px(32.0))
                    .px(px(8.0))
                    .rounded(px(7.0))
                    .bg(theme.row_alt_bg())
                    .when(self.project_popover.error.is_some(), |el| {
                        el.border_1()
                            .border_color(theme.diff_deleted_gutter.alpha(0.7))
                    })
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(crate::icons::render_icon(
                        Icon::Files,
                        13.0,
                        theme.gutter_foreground,
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(self.project_popover.path_input.clone()),
                    )
                    .when(has_input, |row| {
                        row.child(
                            div()
                                .id("project-open-btn")
                                .px(px(8.0))
                                .py(px(3.0))
                                .rounded(px(5.0))
                                .bg(theme.accent.alpha(0.2))
                                .text_xs()
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(theme.foreground)
                                .cursor(CursorStyle::PointingHand)
                                .hover(|s| s.bg(theme.accent.alpha(0.3)))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.submit_project_path(cx);
                                }))
                                .child("Open"),
                        )
                    })
                    .child(
                        div()
                            .id("project-browse-btn")
                            .px(px(8.0))
                            .py(px(3.0))
                            .rounded(px(5.0))
                            .bg(theme.row_selected_bg())
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .cursor(CursorStyle::PointingHand)
                            .hover(|s| s.bg(theme.button_hover_bg()))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.browse_project_folder(cx);
                            }))
                            .child(crate::icons::render_icon(
                                Icon::Files,
                                11.0,
                                theme.foreground,
                            ))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.foreground)
                                    .child("Browse..."),
                            ),
                    ),
            )
            .when_some(self.project_popover.error.clone(), |card, err| {
                card.child(
                    div()
                        .w_full()
                        .min_w_0()
                        .px(px(4.0))
                        .text_size(aera_ui::rem_px(11.0))
                        .line_height(aera_ui::rem_px(14.0))
                        .text_color(theme.diff_deleted_gutter)
                        .child(err),
                )
            })
            .child(
                div()
                    .w_full()
                    .px(px(8.0))
                    .py(px(8.0))
                    .rounded(px(6.0))
                    .bg(theme.row_alt_bg())
                    .text_size(aera_ui::rem_px(10.5))
                    .text_color(theme.gutter_foreground)
                    .child("Tip: Drop a folder from Finder anywhere into this popover to open it."),
            )
    }

    fn render_remote_project_tab(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let border_color = theme.gutter_foreground.alpha(0.24);
        let has_remote_path = !self
            .project_popover
            .remote_path_input
            .read(cx)
            .value()
            .trim()
            .is_empty();
        let selected_host_id = self
            .project_popover
            .selected_host_id
            .clone()
            .or_else(|| self.remote_hosts.first().map(|h| h.id.clone()));
        let selected_host_label = selected_host_id
            .as_deref()
            .and_then(|id| self.remote_hosts.iter().find(|h| h.id == id))
            .map(|h| h.name.clone());
        let browser_open = self.project_popover.remote_browser.open
            && selected_host_id.is_some()
            && self.project_popover.remote_browser.host_id.as_deref()
                == selected_host_id.as_deref();
        let ssh_candidates = super::remote::filter_unadded_ssh_candidates(
            &self.project_popover.ssh_config_candidates,
            &self.remote_hosts,
        );

        div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px(px(2.0))
                    .child(
                        div()
                            .text_size(aera_ui::rem_px(10.0))
                            .font_weight(gpui::FontWeight::BOLD)
                            .text_color(theme.gutter_foreground)
                            .child(format!("REMOTE SERVERS ({})", self.remote_hosts.len())),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .id("remote-import-ssh-btn")
                                    .px(px(7.0))
                                    .py(px(2.0))
                                    .rounded(px(5.0))
                                    .border_1()
                                    .border_color(border_color)
                                    .text_size(aera_ui::rem_px(10.5))
                                    .text_color(theme.foreground)
                                    .cursor(CursorStyle::PointingHand)
                                    .hover(|s| s.bg(theme.button_hover_bg()))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.import_ssh_config_hosts(cx);
                                    }))
                                    .child("Import ~/.ssh/config"),
                            )
                            .child(
                                div()
                                    .id("remote-add-host-toggle")
                                    .px(px(7.0))
                                    .py(px(2.0))
                                    .rounded(px(5.0))
                                    .bg(theme.accent.alpha(0.18))
                                    .border_1()
                                    .border_color(theme.accent.alpha(0.4))
                                    .text_size(aera_ui::rem_px(10.5))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(theme.foreground)
                                    .cursor(CursorStyle::PointingHand)
                                    .hover(|s| s.bg(theme.accent.alpha(0.28)))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.open_add_host_form(window, cx);
                                    }))
                                    .child(if self.project_popover.add_host_open {
                                        "Close Form"
                                    } else {
                                        "+ Add Host"
                                    }),
                            ),
                    ),
            )
            .when(!ssh_candidates.is_empty(), |card| {
                card.child(self.render_ssh_import_candidates(&ssh_candidates, cx))
            })
            .when(self.project_popover.add_host_open, |card| {
                card.child(self.render_add_host_form(cx))
            })
            .child(self.render_remote_hosts_section(selected_host_id.as_deref(), cx))
            .child(div().w_full().h(px(1.0)).bg(border_color))
            .child(
                div()
                    .px(px(2.0))
                    .text_size(aera_ui::rem_px(10.0))
                    .font_weight(gpui::FontWeight::BOLD)
                    .text_color(theme.gutter_foreground)
                    .child(match selected_host_label {
                        Some(name) => format!("OPEN FOLDER ON {}", name.to_uppercase()),
                        None => "SELECT A SERVER ABOVE TO OPEN A FOLDER".to_string(),
                    }),
            )
            .child(
                div()
                    .w_full()
                    .h(px(32.0))
                    .px(px(8.0))
                    .rounded(px(7.0))
                    .bg(theme.row_alt_bg())
                    .when(self.project_popover.error.is_some(), |el| {
                        el.border_1()
                            .border_color(theme.diff_deleted_gutter.alpha(0.7))
                    })
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(crate::icons::render_icon(
                        Icon::Folder,
                        13.0,
                        theme.gutter_foreground,
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(self.project_popover.remote_path_input.clone()),
                    )
                    .when(has_remote_path, |row| {
                        row.child(
                            div()
                                .id("remote-open-folder-btn")
                                .px(px(8.0))
                                .py(px(3.0))
                                .rounded(px(5.0))
                                .bg(theme.accent.alpha(0.22))
                                .text_xs()
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(theme.foreground)
                                .cursor(CursorStyle::PointingHand)
                                .hover(|s| s.bg(theme.accent.alpha(0.32)))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.submit_remote_folder(cx);
                                }))
                                .child("Open"),
                        )
                    })
                    .when(selected_host_id.is_some(), |row| {
                        row.child(
                            div()
                                .id("remote-browse-btn")
                                .px(px(8.0))
                                .py(px(3.0))
                                .rounded(px(5.0))
                                .bg(if browser_open {
                                    theme.accent.alpha(0.18)
                                } else {
                                    theme.row_selected_bg()
                                })
                                .flex()
                                .items_center()
                                .gap(px(4.0))
                                .cursor(CursorStyle::PointingHand)
                                .hover(|s| s.bg(theme.button_hover_bg()))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.toggle_remote_folder_browser(cx);
                                }))
                                .child(crate::icons::render_icon(
                                    if browser_open {
                                        Icon::FolderOpen
                                    } else {
                                        Icon::Folder
                                    },
                                    11.0,
                                    theme.foreground,
                                ))
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.foreground)
                                        .child(if browser_open { "Hide" } else { "Browse..." }),
                                ),
                        )
                    }),
            )
            .when(browser_open, |card| {
                card.child(self.render_remote_folder_browser(cx))
            })
            .when_some(self.project_popover.error.clone(), |card, err| {
                card.child(
                    div()
                        .w_full()
                        .min_w_0()
                        .px(px(4.0))
                        .text_size(aera_ui::rem_px(11.0))
                        .line_height(aera_ui::rem_px(14.0))
                        .text_color(theme.diff_deleted_gutter)
                        .child(err),
                )
            })
    }

    fn render_ssh_import_candidates(
        &self,
        candidates: &[&aera_remote::client::SshConfigHostEntry],
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let border_color = theme.gutter_foreground.alpha(0.24);
        div()
            .w_full()
            .p(px(8.0))
            .rounded(px(7.0))
            .bg(theme.row_alt_bg())
            .border_1()
            .border_color(border_color)
            .flex()
            .flex_col()
            .gap(px(4.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(aera_ui::rem_px(10.0))
                            .font_weight(gpui::FontWeight::BOLD)
                            .text_color(theme.gutter_foreground)
                            .child(format!("SSH CONFIG HOSTS ({})", candidates.len())),
                    )
                    .child(
                        div()
                            .id("ssh-candidates-dismiss")
                            .text_size(aera_ui::rem_px(10.0))
                            .text_color(theme.gutter_foreground)
                            .cursor(CursorStyle::PointingHand)
                            .hover(|s| s.text_color(theme.foreground))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.project_popover.ssh_config_candidates.clear();
                                cx.notify();
                            }))
                            .child("Dismiss"),
                    ),
            )
            .child(
                div()
                    .relative()
                    .w_full()
                    .child(
                        div()
                            .id("ssh-candidates-scroll")
                            .w_full()
                            .max_h(px(200.0))
                            .overflow_y_scroll()
                            .track_scroll(&self.project_popover.ssh_candidates_scroll_handle)
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .children(candidates.iter().enumerate().map(|(ix, entry)| {
                                let entry_clone = (*entry).clone();
                                let subtitle = match (&entry.user, &entry.hostname) {
                                    (Some(u), Some(h)) => format!("{u}@{h}"),
                                    (None, Some(h)) => h.clone(),
                                    _ => entry.alias.clone(),
                                };
                                div()
                                    .id(("ssh-import-row", ix))
                                    .w_full()
                                    .px(px(6.0))
                                    .py(px(4.0))
                                    .rounded(px(5.0))
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(6.0))
                                    .hover(|s| s.bg(theme.row_hover_bg()))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .flex()
                                            .items_center()
                                            .gap(px(6.0))
                                            .child(
                                                div()
                                                    .flex_shrink_0()
                                                    .text_xs()
                                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                                    .text_color(theme.foreground)
                                                    .child(entry.alias.clone()),
                                            )
                                            .child(
                                                div()
                                                    .min_w_0()
                                                    .text_size(aera_ui::rem_px(10.5))
                                                    .text_color(theme.gutter_foreground)
                                                    .overflow_hidden()
                                                    .text_ellipsis()
                                                    .whitespace_nowrap()
                                                    .child(subtitle),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .id(("ssh-import-add", ix))
                                            .flex_shrink_0()
                                            .px(px(7.0))
                                            .py(px(2.0))
                                            .rounded(px(4.0))
                                            .bg(theme.accent.alpha(0.18))
                                            .text_size(aera_ui::rem_px(10.5))
                                            .text_color(theme.foreground)
                                            .cursor(CursorStyle::PointingHand)
                                            .hover(|s| s.bg(theme.accent.alpha(0.28)))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.add_imported_ssh_host(&entry_clone, cx);
                                            }))
                                            .child("Add"),
                                    )
                            })),
                    )
                    .child(OverlayScrollbar::scroll(
                        "ssh-candidates-scrollbar",
                        self.project_popover.ssh_candidates_scroll_handle.clone(),
                        theme.foreground.alpha(0.30).into(),
                    )),
            )
    }

    fn render_add_host_form(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let border_color = theme.gutter_foreground.alpha(0.24);
        let is_editing = self.project_popover.editing_host_id.is_some();
        let input_box = |input: Entity<TextInput>| {
            div()
                .h(px(26.0))
                .px(px(8.0))
                .rounded(px(5.0))
                .bg(theme.panel_bg())
                .border_1()
                .border_color(border_color)
                .flex()
                .items_center()
                .child(input)
        };

        div()
            .w_full()
            .p(px(8.0))
            .rounded(px(7.0))
            .bg(theme.row_alt_bg())
            .border_1()
            .border_color(border_color)
            .flex()
            .flex_col()
            .gap(px(6.0))
            .when(is_editing, |form| {
                form.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_size(aera_ui::rem_px(10.0))
                                .font_weight(gpui::FontWeight::BOLD)
                                .text_color(theme.gutter_foreground)
                                .child("EDIT REMOTE HOST"),
                        )
                        .child(
                            div()
                                .id("edit-host-cancel-btn")
                                .text_size(aera_ui::rem_px(10.0))
                                .text_color(theme.gutter_foreground)
                                .cursor(CursorStyle::PointingHand)
                                .hover(|s| s.text_color(theme.foreground))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.close_host_form(cx);
                                }))
                                .child("Cancel"),
                        ),
                )
            })
            .child(input_box(self.project_popover.host_name_input.clone()))
            .child(input_box(self.project_popover.host_target_input.clone()))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        div()
                            .w(px(96.0))
                            .child(input_box(self.project_popover.host_port_input.clone())),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(input_box(self.project_popover.host_identity_input.clone())),
                    ),
            )
            .child(input_box(self.project_popover.host_cwd_input.clone()))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(6.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .id("add-host-sync-toggle")
                                    .px(px(6.0))
                                    .py(px(2.0))
                                    .rounded(px(4.0))
                                    .border_1()
                                    .border_color(border_color)
                                    .text_size(aera_ui::rem_px(10.0))
                                    .text_color(if self.project_popover.host_auto_sync_profiles {
                                        theme.accent
                                    } else {
                                        theme.gutter_foreground
                                    })
                                    .cursor(CursorStyle::PointingHand)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.project_popover.host_auto_sync_profiles =
                                            !this.project_popover.host_auto_sync_profiles;
                                        cx.notify();
                                    }))
                                    .child(if self.project_popover.host_auto_sync_profiles {
                                        "Sync profiles: On"
                                    } else {
                                        "Sync profiles: Off"
                                    }),
                            )
                            .child(
                                div()
                                    .id("add-host-upload-toggle")
                                    .px(px(6.0))
                                    .py(px(2.0))
                                    .rounded(px(4.0))
                                    .border_1()
                                    .border_color(border_color)
                                    .text_size(aera_ui::rem_px(10.0))
                                    .text_color(if self.project_popover.host_upload_over_ssh {
                                        theme.accent
                                    } else {
                                        theme.gutter_foreground
                                    })
                                    .cursor(CursorStyle::PointingHand)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.project_popover.host_upload_over_ssh =
                                            !this.project_popover.host_upload_over_ssh;
                                        cx.notify();
                                    }))
                                    .child(if self.project_popover.host_upload_over_ssh {
                                        "Daemon upload: On"
                                    } else {
                                        "Daemon upload: Off"
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .id("add-host-submit-btn")
                            .px(px(10.0))
                            .py(px(3.0))
                            .rounded(px(5.0))
                            .bg(theme.accent.alpha(0.22))
                            .border_1()
                            .border_color(theme.accent.alpha(0.45))
                            .text_xs()
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(theme.foreground)
                            .cursor(CursorStyle::PointingHand)
                            .hover(|s| s.bg(theme.accent.alpha(0.32)))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.submit_add_host_form(cx);
                            }))
                            .child("Save & Connect"),
                    ),
            )
    }

    fn render_remote_hosts_section(
        &self,
        selected_host_id: Option<&str>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let border_color = theme.gutter_foreground.alpha(0.24);

        if self.remote_hosts.is_empty() {
            return div()
                .w_full()
                .p(px(10.0))
                .rounded(px(7.0))
                .bg(theme.row_alt_bg())
                .border_1()
                .border_color(border_color)
                .text_xs()
                .text_color(theme.gutter_foreground)
                .child("No remote servers configured. Import ~/.ssh/config or add a host.")
                .into_any_element();
        }

        let hosts_max_h = if self.project_popover.remote_browser.open {
            140.0
        } else {
            230.0
        };

        div()
            .id("remote-hosts-scroll")
            .relative()
            .w_full()
            .max_h(px(hosts_max_h))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .children(self.remote_hosts.iter().enumerate().map(|(ix, host)| {
                let is_selected = selected_host_id == Some(host.id.as_str());
                let is_drawer_open =
                    self.project_popover.agents_drawer_host_id.as_deref() == Some(host.id.as_str());
                let is_editing_this = self.project_popover.add_host_open
                    && self.project_popover.editing_host_id.as_deref() == Some(host.id.as_str());
                let (status_text, status_color, _) = self.remote_host_status_summary(&host.id);
                let error_detail = self.remote_host_meta.get(&host.id).and_then(|meta| {
                    meta.last_error.clone().or_else(|| {
                        if let ConnectionState::Failed { error } = &meta.state {
                            Some(error.clone())
                        } else {
                            None
                        }
                    })
                });
                let target_label = match host.port {
                    Some(port) => format!("{}:{port}", host.ssh_target),
                    None => host.ssh_target.clone(),
                };
                let (running, needs_approval) = self.host_active_session_counts(&host.id, cx);
                let is_online = self
                    .remote_host_meta
                    .get(&host.id)
                    .is_some_and(|m| matches!(m.state, ConnectionState::Connected { .. }));

                let host_id_select = host.id.clone();
                let host_id_conn = host.id.clone();
                let host_id_agents = host.id.clone();
                let host_id_edit = host.id.clone();
                let host_id_del = host.id.clone();

                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(
                        div()
                            .id(("remote-host-row", ix))
                            .debug_selector(move || format!("remote-host-row-{ix}"))
                            .w_full()
                            .px(px(8.0))
                            .py(px(6.0))
                            .rounded(px(6.0))
                            .bg(if is_selected {
                                theme.row_selected_bg()
                            } else {
                                theme.row_alt_bg()
                            })
                            .border_1()
                            .border_color(if is_selected {
                                theme.accent.alpha(0.45)
                            } else {
                                border_color
                            })
                            .flex()
                            .flex_col()
                            .gap(px(4.0))
                            .cursor(CursorStyle::PointingHand)
                            .hover(|s| s.bg(theme.row_hover_bg()))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.select_remote_host_in_popover(host_id_select.clone(), cx);
                            }))
                            .child(
                                div()
                                    .w_full()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(6.0))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .flex()
                                            .flex_col()
                                            .gap(px(2.0))
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(6.0))
                                                    .child(
                                                        div()
                                                            .w(px(7.0))
                                                            .h(px(7.0))
                                                            .rounded_full()
                                                            .flex_shrink_0()
                                                            .bg(status_color),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_xs()
                                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                                            .text_color(theme.foreground)
                                                            .overflow_hidden()
                                                            .text_ellipsis()
                                                            .whitespace_nowrap()
                                                            .child(host.name.clone()),
                                                    )
                                                    .when(running > 0, |el| {
                                                        el.child(
                                                            div()
                                                                .px(px(4.0))
                                                                .rounded(px(4.0))
                                                                .bg(theme.accent.alpha(0.18))
                                                                .text_size(aera_ui::rem_px(9.5))
                                                                .text_color(theme.accent)
                                                                .child(format!("{running} agent")),
                                                        )
                                                    })
                                                    .when(needs_approval > 0, |el| {
                                                        el.child(
                                                            div()
                                                                .px(px(4.0))
                                                                .rounded(px(4.0))
                                                                .bg(theme
                                                                    .diff_modified_gutter
                                                                    .alpha(0.2))
                                                                .text_size(aera_ui::rem_px(9.5))
                                                                .text_color(
                                                                    theme.diff_modified_gutter,
                                                                )
                                                                .child(format!(
                                                                    "{needs_approval} pending"
                                                                )),
                                                        )
                                                    }),
                                            )
                                            .child(
                                                div()
                                                    .text_size(aera_ui::rem_px(10.0))
                                                    .text_color(theme.gutter_foreground)
                                                    .overflow_hidden()
                                                    .text_ellipsis()
                                                    .whitespace_nowrap()
                                                    .child(format!(
                                                        "{target_label} • {status_text}"
                                                    )),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .flex()
                                            .items_center()
                                            .gap(px(4.0))
                                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                                cx.stop_propagation();
                                            })
                                            .child(
                                                div()
                                                    .id(("remote-host-connect", ix))
                                                    .px(px(6.0))
                                                    .py(px(2.0))
                                                    .rounded(px(4.0))
                                                    .border_1()
                                                    .border_color(border_color)
                                                    .text_size(aera_ui::rem_px(10.0))
                                                    .text_color(theme.foreground)
                                                    .cursor(CursorStyle::PointingHand)
                                                    .hover(|s| s.bg(theme.button_hover_bg()))
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        if is_online {
                                                            this.disconnect_remote_host(
                                                                &host_id_conn,
                                                                cx,
                                                            );
                                                        } else {
                                                            this.connect_remote_host(
                                                                host_id_conn.clone(),
                                                                cx,
                                                            );
                                                        }
                                                    }))
                                                    .child(if is_online {
                                                        "Disconnect"
                                                    } else {
                                                        "Connect"
                                                    }),
                                            )
                                            .child(
                                                div()
                                                    .id(("remote-host-agents", ix))
                                                    .px(px(6.0))
                                                    .py(px(2.0))
                                                    .rounded(px(4.0))
                                                    .bg(if is_drawer_open {
                                                        theme.accent.alpha(0.22)
                                                    } else {
                                                        theme.panel_header_bg()
                                                    })
                                                    .border_1()
                                                    .border_color(border_color)
                                                    .text_size(aera_ui::rem_px(10.0))
                                                    .text_color(theme.foreground)
                                                    .cursor(CursorStyle::PointingHand)
                                                    .hover(|s| s.bg(theme.button_hover_bg()))
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        if this
                                                            .project_popover
                                                            .agents_drawer_host_id
                                                            .as_deref()
                                                            == Some(host_id_agents.as_str())
                                                        {
                                                            this.project_popover
                                                                .agents_drawer_host_id = None;
                                                        } else {
                                                            this.project_popover
                                                                .agents_drawer_host_id =
                                                                Some(host_id_agents.clone());
                                                            this.probe_remote_host_agents(
                                                                host_id_agents.clone(),
                                                                cx,
                                                            );
                                                        }
                                                        cx.notify();
                                                    }))
                                                    .child("Agents"),
                                            )
                                            .child(
                                                div()
                                                    .id(("remote-host-edit", ix))
                                                    .w(px(18.0))
                                                    .h(px(18.0))
                                                    .rounded(px(4.0))
                                                    .bg(if is_editing_this {
                                                        theme.accent.alpha(0.22)
                                                    } else {
                                                        theme.panel_header_bg()
                                                    })
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .cursor(CursorStyle::PointingHand)
                                                    .hover(|s| s.bg(theme.button_hover_bg()))
                                                    .on_click(cx.listener(
                                                        move |this, _, window, cx| {
                                                            this.open_edit_host_form(
                                                                &host_id_edit,
                                                                window,
                                                                cx,
                                                            );
                                                        },
                                                    ))
                                                    .child(crate::icons::render_icon(
                                                        Icon::Pencil,
                                                        10.0,
                                                        if is_editing_this {
                                                            theme.accent
                                                        } else {
                                                            theme.gutter_foreground
                                                        },
                                                    )),
                                            )
                                            .child(
                                                div()
                                                    .id(("remote-host-delete", ix))
                                                    .w(px(18.0))
                                                    .h(px(18.0))
                                                    .rounded(px(4.0))
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .cursor(CursorStyle::PointingHand)
                                                    .hover(|s| s.bg(theme.button_hover_bg()))
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        this.delete_remote_host(&host_id_del, cx);
                                                    }))
                                                    .child(crate::icons::render_icon(
                                                        Icon::Close,
                                                        10.0,
                                                        theme.gutter_foreground,
                                                    )),
                                            ),
                                    ),
                            )
                            .when_some(error_detail, |row, err| {
                                row.child(
                                    div()
                                        .debug_selector(move || format!("remote-host-error-{ix}"))
                                        .w_full()
                                        .min_w_0()
                                        .text_size(aera_ui::rem_px(10.0))
                                        .line_height(aera_ui::rem_px(13.0))
                                        .text_color(theme.diff_deleted_gutter)
                                        .child(err),
                                )
                            }),
                    )
                    .when(is_drawer_open, |container| {
                        container.child(self.render_host_agents_drawer(&host.id, cx))
                    })
            }))
            .into_any_element()
    }

    fn render_host_agents_drawer(&self, host_id: &str, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let border_color = theme.gutter_foreground.alpha(0.24);
        let meta = self
            .remote_host_meta
            .get(host_id)
            .cloned()
            .unwrap_or_default();
        let platform_key = meta
            .platform
            .map(aera_remote::protocol::rpc::RemotePlatform::registry_key);
        let host_for_sync = host_id.to_string();
        let host_for_mode = host_id.to_string();

        let compatible_entries: Vec<_> = self
            .agent_store
            .read(cx)
            .registry_agents()
            .iter()
            .filter(|entry| match platform_key {
                Some(pk) => entry.binary_target_for_platform(pk).is_some(),
                None => false,
            })
            .cloned()
            .collect();

        div()
            .w_full()
            .p(px(8.0))
            .rounded(px(6.0))
            .bg(theme.panel_bg())
            .border_1()
            .border_color(border_color)
            .flex()
            .flex_col()
            .gap(px(6.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_size(aera_ui::rem_px(10.0))
                            .font_weight(gpui::FontWeight::BOLD)
                            .text_color(theme.gutter_foreground)
                            .child(match platform_key {
                                Some(pk) => format!("HOST AGENTS & PROFILES ({pk})"),
                                None => "HOST AGENTS & PROFILES (connect to probe)".to_string(),
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .child(
                                div()
                                    .id("drawer-toggle-sync-mode")
                                    .px(px(6.0))
                                    .py(px(2.0))
                                    .rounded(px(4.0))
                                    .border_1()
                                    .border_color(border_color)
                                    .text_size(aera_ui::rem_px(9.5))
                                    .text_color(theme.foreground)
                                    .cursor(CursorStyle::PointingHand)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.toggle_remote_sync_mode(&host_for_mode, cx);
                                    }))
                                    .child(match meta.sync_mode {
                                        ProfileSyncMode::BidirectionalSync => "Bidirectional",
                                        ProfileSyncMode::RemoteOnly => "Remote-only",
                                    }),
                            )
                            .child(
                                div()
                                    .id("drawer-sync-profiles-now")
                                    .px(px(6.0))
                                    .py(px(2.0))
                                    .rounded(px(4.0))
                                    .bg(theme.accent.alpha(0.18))
                                    .text_size(aera_ui::rem_px(9.5))
                                    .text_color(theme.foreground)
                                    .cursor(CursorStyle::PointingHand)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if !meta.syncing_profiles {
                                            this.sync_remote_profiles_now(
                                                host_for_sync.clone(),
                                                cx,
                                            );
                                        }
                                    }))
                                    .child(if meta.syncing_profiles {
                                        "Syncing..."
                                    } else {
                                        "Sync Profiles"
                                    }),
                            ),
                    ),
            )
            .when_some(meta.last_error.clone(), |el, err| {
                el.child(
                    div()
                        .w_full()
                        .min_w_0()
                        .text_size(aera_ui::rem_px(10.0))
                        .line_height(aera_ui::rem_px(13.0))
                        .text_color(theme.diff_deleted_gutter)
                        .child(err),
                )
            })
            .when(
                compatible_entries.is_empty() && !meta.installed_agents.is_empty(),
                |el| {
                    el.children(meta.installed_agents.iter().map(|st| {
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .text_size(aera_ui::rem_px(10.5))
                            .child(
                                div()
                                    .text_color(theme.foreground)
                                    .child(st.agent_id.clone()),
                            )
                            .child(
                                div()
                                    .text_color(if st.installed {
                                        theme.diff_added_gutter
                                    } else {
                                        theme.gutter_foreground
                                    })
                                    .child(if st.installed {
                                        st.version
                                            .clone()
                                            .unwrap_or_else(|| "Installed".to_string())
                                    } else {
                                        "Not installed".to_string()
                                    }),
                            )
                    }))
                },
            )
            .children(
                compatible_entries
                    .into_iter()
                    .enumerate()
                    .map(|(ix, entry)| {
                        let status = meta
                            .installed_agents
                            .iter()
                            .find(|s| s.agent_id == entry.id);
                        let is_installed = status.is_some_and(|s| s.installed);
                        let installed_version = status.and_then(|s| s.version.as_deref());
                        let needs_update =
                            is_installed && installed_version.is_some_and(|v| v != entry.version);
                        let is_installing =
                            meta.installing_agent_id.as_deref() == Some(entry.id.as_str());
                        let host_install = host_id.to_string();
                        let entry_install = entry.clone();

                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(6.0))
                            .py(px(2.0))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(aera_ui::rem_px(10.5))
                                    .text_color(theme.foreground)
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .whitespace_nowrap()
                                    .child(format!("{} (v{})", entry.name, entry.version)),
                            )
                            .child(if is_installed && !needs_update {
                                div()
                                    .text_size(aera_ui::rem_px(10.0))
                                    .text_color(theme.diff_added_gutter)
                                    .child(
                                        status
                                            .and_then(|s| s.version.clone())
                                            .unwrap_or_else(|| "Installed".to_string()),
                                    )
                                    .into_any_element()
                            } else {
                                let action_label = match (needs_update, is_installing) {
                                    (true, true) => "Updating...",
                                    (true, false) => "Update",
                                    (false, true) => "Installing...",
                                    (false, false) => "Install",
                                };
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .when_some(
                                        needs_update
                                            .then(|| installed_version.map(str::to_string))
                                            .flatten(),
                                        |row, old_ver| {
                                            row.child(
                                                div()
                                                    .text_size(aera_ui::rem_px(10.0))
                                                    .text_color(theme.gutter_foreground)
                                                    .child(format!("v{old_ver}")),
                                            )
                                        },
                                    )
                                    .child(
                                        div()
                                            .id(("drawer-install-agent", ix))
                                            .px(px(7.0))
                                            .py(px(2.0))
                                            .rounded(px(4.0))
                                            .bg(theme.accent.alpha(0.18))
                                            .text_size(aera_ui::rem_px(10.0))
                                            .text_color(theme.foreground)
                                            .cursor(CursorStyle::PointingHand)
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                if !is_installing {
                                                    this.install_remote_agent(
                                                        host_install.clone(),
                                                        &entry_install,
                                                        cx,
                                                    );
                                                }
                                            }))
                                            .child(action_label),
                                    )
                                    .into_any_element()
                            })
                    }),
            )
    }
}
