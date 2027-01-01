use super::*;

impl AeraApp {
    pub(super) fn focus_settings_search(
        &self,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        if self.settings_ui.search_open
            && let Some(window) = window
        {
            let focus = self.settings_ui.search_input.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
        }
    }

    pub(crate) fn toggle_settings_popup(
        &mut self,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        self.project_popover.close();
        self.projects_panel.settings_popup = None;
        self.projects_panel.context_menu = None;
        self.branch_popover.open = false;
        self.branch_popover.new_worktree_open = false;
        self.branch_popover.worktree_error = None;
        self.settings_ui.popup_open = !self.settings_ui.popup_open;
        if self.settings_ui.popup_open {
            self.close_all_agent_popovers(cx);
            self.focus_settings_search(window, cx);
        }
        cx.notify();
    }

    pub(crate) fn close_settings_popup(&mut self, cx: &mut Context<Self>) {
        if self.settings_ui.popup_open {
            self.settings_ui.popup_open = false;
            cx.notify();
        }
    }

    pub(crate) fn update_settings(
        &mut self,
        cx: &mut Context<Self>,
        mutate: impl FnOnce(&mut AppSettings),
    ) {
        mutate(&mut self.settings);
        self.settings = self.settings.clone().clamped();
        self.save_settings();
        self.apply_settings(cx);
    }

    pub(crate) fn effective_terminal_font_size(&self) -> f32 {
        (self.settings.terminal_font_size * self.settings.ui_zoom).clamp(6.0, 48.0)
    }

    pub(super) fn apply_settings(&mut self, cx: &mut Context<Self>) {
        self.theme = self.settings.resolved_theme();
        let icon_scale = self.settings.effective_icon_scale();
        aera_ui::set_icon_scale(icon_scale);
        aera_file_icons::set_icon_scale(icon_scale);
        aera_agent_chat::set_aura_fps(self.settings.projects_aura_fps);
        let mb_theme = Arc::new(multibuffer_theme_from(
            self.theme,
            self.settings.editor_font_size,
            self.settings.editor_line_height,
            self.settings.ui_zoom,
            self.settings.editor_font_weight,
        ));
        self.multibuffer_theme = mb_theme.clone();
        let preview_theme = Arc::new(markdown_preview_theme_from(
            self.theme,
            self.settings.editor_font_size,
            self.settings.ui_zoom,
        ));
        self.markdown_preview_theme = preview_theme.clone();
        for preview in self
            .slots
            .iter()
            .filter_map(|s| s.markdown_preview.as_ref())
        {
            preview
                .view
                .update(cx, |view, cx| view.set_theme(preview_theme.clone(), cx));
        }

        for editor in self.slots.iter().filter_map(|s| s.editor.as_ref()) {
            editor.update(cx, |view, cx| view.set_theme(mb_theme.clone(), cx));
        }
        if let Some(review) = &self.review_state {
            review
                .view
                .update(cx, |view, cx| view.set_theme(mb_theme.clone(), cx));
        }
        if let Some(commit_diff) = &self.commit_diff {
            commit_diff
                .view
                .update(cx, |view, cx| view.set_theme(mb_theme.clone(), cx));
        }
        for gs in self.slots.iter().filter_map(|s| s.global_search.as_ref()) {
            gs.view
                .update(cx, |view, cx| view.set_theme(mb_theme.clone(), cx));
        }
        let chat_theme = chat_theme_from(
            self.theme,
            mb_theme,
            self.settings.ui_zoom,
            self.settings.agent_chat_font_size,
            self.settings.agent_chat_font_weight,
            icon_scale,
        );
        ChatTheme::set_global(chat_theme.clone(), cx);
        let layout_widths = self.settings.chat_layout_widths();
        let smooth_scroll = self.settings.agent_chat_smooth_scroll;
        let system_prompt = self.settings.agent_system_prompt_config();
        let roles = self.settings.agent_roles.clone();
        if let Some(viewer) = &self.image_viewer {
            let theme_for_viewer = chat_theme.clone();
            viewer.update(cx, |v, cx| v.set_theme(theme_for_viewer, cx));
        }
        #[cfg(target_os = "macos")]
        if let Some(viewer) = &self.video_viewer {
            let theme_for_viewer = chat_theme.clone();
            viewer.update(cx, |v, cx| v.set_theme(theme_for_viewer, cx));
        }
        self.agent_store.update(cx, |store, cx| {
            store.set_theme(chat_theme, cx);
            store.set_layout_widths(layout_widths, cx);
            store.set_smooth_scroll_enabled(smooth_scroll, cx);
            store.set_system_prompt(system_prompt, cx);
            store.set_roles(roles, cx);
        });

        let term_theme = terminal_theme_from(self.theme);
        let term_font_size = self.effective_terminal_font_size();
        let term_font_weight = self.settings.terminal_font_weight.to_gpui();
        let term_mode: aera_terminal::TerminalDisplayMode =
            self.settings.terminal_default_mode.into();
        let term_shell = self.settings.terminal_shell_override();
        for terminal in self.slots.iter().filter_map(|s| s.terminal.as_ref()) {
            terminal.update(cx, |tp, cx| {
                tp.set_theme(term_theme, cx);
                tp.set_font_size(term_font_size, cx);
                tp.set_font_weight(term_font_weight, cx);
                tp.set_default_display_mode(term_mode);
                tp.set_shell(term_shell.clone());
            });
        }

        self.history.graph_visible = self.settings.history_show_graph;
        cx.refresh_windows();
        cx.notify();
    }

    pub(crate) fn toggle_settings_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings_ui.search_open = !self.settings_ui.search_open;
        if self.settings_ui.search_open {
            let focus = self.settings_ui.search_input.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
        } else {
            self.settings_ui
                .search_input
                .update(cx, |input, cx| input.set_value("", cx));
        }
        cx.notify();
    }

    pub(crate) fn clear_settings_search(
        &mut self,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        self.settings_ui
            .search_input
            .update(cx, |input, cx| input.set_value("", cx));
        self.focus_settings_search(window, cx);
        cx.notify();
    }

    pub(crate) fn reset_all_settings(&mut self, cx: &mut Context<Self>) {
        self.settings = AppSettings::default();
        self.save_settings();
        self.settings_ui.status = None;
        self.settings_ui
            .shell_input
            .update(cx, |input, cx| input.set_value("", cx));
        self.settings_ui
            .system_prompt_input
            .update(cx, |input, cx| input.set_value("", cx));
        self.settings_ui.selected_role_id = None;
        self.settings_ui.creating_new_role = false;
        self.agent_store.update(cx, |store, cx| {
            store.set_avatar_size(aera_agent_chat::avatar_settings::DEFAULT_AVATAR_SIZE, cx);
        });
        self.apply_settings(cx);
    }

    pub(crate) fn clear_settings_status(&mut self, cx: &mut Context<Self>) {
        self.settings_ui.status = None;
        cx.notify();
    }

    pub(super) fn default_yaml_dialog_dir(&self) -> PathBuf {
        if let Some(home) = aera_ui::home_dir() {
            let desktop = home.join("Desktop");
            if desktop.is_dir() {
                return desktop;
            }
            if home.is_dir() {
                return home;
            }
        }
        self.project_path
            .clone()
            .filter(|p| p.is_dir())
            .unwrap_or_else(|| PathBuf::from("."))
    }

    pub(crate) fn export_settings_yaml(&mut self, cx: &mut Context<Self>) {
        let avatar_size = self.agent_store.read(cx).avatar_size();
        let yaml = self.settings.to_yaml(Some(avatar_size));
        let dir = self.default_yaml_dialog_dir();
        let rx = cx.prompt_for_new_path(&dir, Some("aera-settings.yaml"));

        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(path))) = rx.await else {
                return;
            };
            let write_path = path.clone();
            let result = cx
                .background_executor()
                .spawn(async move { std::fs::write(&write_path, yaml) })
                .await;
            let file_label = path
                .file_name()
                .and_then(|n| n.to_str())
                .map_or_else(|| path.display().to_string(), ToString::to_string);
            let _ = this.update(cx, |app, cx| {
                app.settings_ui.status = Some(match result {
                    Ok(()) => SettingsStatusMessage {
                        text: format!("Exported settings to {file_label}"),
                        is_error: false,
                    },
                    Err(err) => SettingsStatusMessage {
                        text: format!("Failed to export YAML: {err}"),
                        is_error: true,
                    },
                });
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn import_settings_yaml(&mut self, cx: &mut Context<Self>) {
        self.settings_ui.status = None;
        cx.notify();
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Import Settings (YAML)".into()),
        });

        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let read_path = path.clone();
            let read_res = cx
                .background_executor()
                .spawn(async move { std::fs::read_to_string(&read_path) })
                .await;

            let _ = this.update(cx, |app, cx| match read_res {
                Ok(raw) => match AppSettings::from_yaml(&raw) {
                    Ok(bundle) => app.apply_imported_yaml_bundle(bundle, &path, cx),
                    Err(err) => {
                        app.settings_ui.status = Some(SettingsStatusMessage {
                            text: format!("Invalid YAML: {err}"),
                            is_error: true,
                        });
                        cx.notify();
                    }
                },
                Err(err) => {
                    app.settings_ui.status = Some(SettingsStatusMessage {
                        text: format!("Failed to read file: {err}"),
                        is_error: true,
                    });
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn apply_imported_yaml_bundle(
        &mut self,
        bundle: YamlSettingsBundle,
        source_path: &Path,
        cx: &mut Context<Self>,
    ) {
        self.settings = bundle.settings.clamped();
        self.save_settings();
        let shell = self.settings.terminal_shell.clone();
        self.settings_ui
            .shell_input
            .update(cx, |input, cx| input.set_value(shell, cx));
        let system_prompt = self.settings.agent_system_prompt.clone();
        self.settings_ui
            .system_prompt_input
            .update(cx, |input, cx| input.set_value(system_prompt, cx));
        if let Some(avatar_size) = bundle.agent_avatar_size {
            self.agent_store.update(cx, |store, cx| {
                store.set_avatar_size(avatar_size, cx);
            });
        }
        let file_label = source_path
            .file_name()
            .and_then(|n| n.to_str())
            .map_or_else(|| source_path.display().to_string(), ToString::to_string);
        self.settings_ui.status = Some(SettingsStatusMessage {
            text: format!("Imported settings from {file_label}"),
            is_error: false,
        });
        self.apply_settings(cx);
    }

    pub(crate) fn set_theme_id(&mut self, theme_id: &str, cx: &mut Context<Self>) {
        let id = theme_id.to_string();
        self.update_settings(cx, |s| s.theme_id = id);
    }

    pub(crate) fn step_ui_zoom(
        &mut self,
        delta: f32,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        self.update_settings(cx, |s| {
            let next = ((s.ui_zoom + delta) * 100.0).round() / 100.0;
            s.ui_zoom = next.clamp(MIN_UI_ZOOM, MAX_UI_ZOOM);
        });
        if let Some(window) = window {
            window.set_rem_size(px(self.settings.effective_rem_size()));
            window.refresh();
        }
    }

    pub(crate) fn reset_ui_zoom(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        self.update_settings(cx, |s| s.ui_zoom = DEFAULT_UI_ZOOM);
        if let Some(window) = window {
            window.set_rem_size(px(self.settings.effective_rem_size()));
            window.refresh();
        }
    }

    pub(crate) fn step_ui_font_size(
        &mut self,
        delta: f32,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        self.update_settings(cx, |s| {
            s.ui_font_size = (s.ui_font_size + delta).clamp(
                crate::settings::MIN_UI_FONT_SIZE,
                crate::settings::MAX_UI_FONT_SIZE,
            );
        });
        if let Some(window) = window {
            window.set_rem_size(px(self.settings.effective_rem_size()));
            window.refresh();
        }
    }

    pub(crate) fn reset_ui_font_size(
        &mut self,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        self.update_settings(cx, |s| {
            s.ui_font_size = crate::settings::DEFAULT_UI_FONT_SIZE;
        });
        if let Some(window) = window {
            window.set_rem_size(px(self.settings.effective_rem_size()));
            window.refresh();
        }
    }

    pub(crate) fn set_ui_font_weight(
        &mut self,
        weight: crate::settings::FontWeightSetting,
        cx: &mut Context<Self>,
    ) {
        self.update_settings(cx, |s| s.ui_font_weight = weight);
    }

    pub(crate) fn step_ui_icon_size(&mut self, delta: f32, cx: &mut Context<Self>) {
        self.update_settings(cx, |s| {
            s.ui_icon_size = (s.ui_icon_size + delta).clamp(
                crate::settings::MIN_ICON_SIZE,
                crate::settings::MAX_ICON_SIZE,
            );
        });
    }

    pub(crate) fn reset_ui_icon_size(&mut self, cx: &mut Context<Self>) {
        self.update_settings(cx, |s| {
            s.ui_icon_size = crate::settings::DEFAULT_ICON_SIZE;
        });
    }

    pub(crate) fn set_editor_font_weight(
        &mut self,
        weight: crate::settings::FontWeightSetting,
        cx: &mut Context<Self>,
    ) {
        self.update_settings(cx, |s| s.editor_font_weight = weight);
    }

    pub(crate) fn set_terminal_font_weight(
        &mut self,
        weight: crate::settings::FontWeightSetting,
        cx: &mut Context<Self>,
    ) {
        self.update_settings(cx, |s| s.terminal_font_weight = weight);
    }

    pub(crate) fn step_agent_chat_font_size(&mut self, delta: f32, cx: &mut Context<Self>) {
        self.update_settings(cx, |s| {
            s.agent_chat_font_size = (s.agent_chat_font_size + delta).clamp(
                crate::settings::MIN_CHAT_FONT_SIZE,
                crate::settings::MAX_CHAT_FONT_SIZE,
            );
        });
    }

    pub(crate) fn set_agent_chat_font_weight(
        &mut self,
        weight: crate::settings::FontWeightSetting,
        cx: &mut Context<Self>,
    ) {
        self.update_settings(cx, |s| s.agent_chat_font_weight = weight);
    }

    pub(crate) fn step_editor_font_size(&mut self, delta: f32, cx: &mut Context<Self>) {
        self.update_settings(cx, |s| {
            s.editor_font_size = (s.editor_font_size + delta).clamp(MIN_FONT_SIZE, MAX_FONT_SIZE);
            if s.editor_line_height < s.editor_font_size + 2.0 {
                s.editor_line_height =
                    (s.editor_font_size + 4.0).clamp(MIN_LINE_HEIGHT, MAX_LINE_HEIGHT);
            }
        });
    }

    pub(crate) fn step_editor_line_height(&mut self, delta: f32, cx: &mut Context<Self>) {
        self.update_settings(cx, |s| {
            let min_lh = (s.editor_font_size + 2.0).max(MIN_LINE_HEIGHT);
            s.editor_line_height = (s.editor_line_height + delta).clamp(min_lh, MAX_LINE_HEIGHT);
        });
    }

    pub(crate) fn step_terminal_font_size(&mut self, delta: f32, cx: &mut Context<Self>) {
        self.update_settings(cx, |s| {
            s.terminal_font_size =
                (s.terminal_font_size + delta).clamp(MIN_FONT_SIZE, MAX_FONT_SIZE);
        });
    }

    pub(crate) fn set_terminal_default_mode(
        &mut self,
        mode: TerminalModeSetting,
        cx: &mut Context<Self>,
    ) {
        self.update_settings(cx, |s| s.terminal_default_mode = mode);
    }

    pub(crate) fn apply_terminal_shell_from_input(&mut self, cx: &mut Context<Self>) {
        let raw = self
            .settings_ui
            .shell_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        self.settings_ui
            .shell_input
            .update(cx, |input, cx| input.set_value(raw.clone(), cx));
        self.update_settings(cx, |s| s.terminal_shell = raw);
    }

    pub(crate) fn reset_terminal_shell(&mut self, cx: &mut Context<Self>) {
        self.settings_ui
            .shell_input
            .update(cx, |input, cx| input.set_value("", cx));
        self.update_settings(cx, |s| s.terminal_shell.clear());
    }

    pub(crate) fn toggle_history_show_graph(&mut self, cx: &mut Context<Self>) {
        self.update_settings(cx, |s| s.history_show_graph = !s.history_show_graph);
    }

    pub(crate) fn step_agent_avatar_size(&mut self, delta: f32, cx: &mut Context<Self>) {
        let current = self.agent_store.read(cx).avatar_size();
        self.agent_store.update(cx, |store, cx| {
            store.set_avatar_size(current + delta, cx);
        });
        cx.notify();
    }

    pub(crate) fn step_agent_chat_text_width(&mut self, delta: f32, cx: &mut Context<Self>) {
        self.update_settings(cx, |s| {
            s.agent_chat_text_width = Some(step_optional_chat_width(
                s.agent_chat_text_width,
                delta,
                aera_agent_chat::DEFAULT_CUSTOM_CHAT_TEXT_WIDTH,
            ));
        });
    }

    pub(crate) fn toggle_agent_chat_text_width_full(&mut self, cx: &mut Context<Self>) {
        self.update_settings(cx, |s| {
            s.agent_chat_text_width = if s.agent_chat_text_width.is_some() {
                None
            } else {
                Some(aera_agent_chat::DEFAULT_CUSTOM_CHAT_TEXT_WIDTH)
            };
        });
    }

    pub(crate) fn step_agent_chat_tool_width(&mut self, delta: f32, cx: &mut Context<Self>) {
        self.update_settings(cx, |s| {
            s.agent_chat_tool_width = Some(step_optional_chat_width(
                s.agent_chat_tool_width,
                delta,
                aera_agent_chat::DEFAULT_CUSTOM_CHAT_TOOL_WIDTH,
            ));
        });
    }

    pub(crate) fn toggle_agent_chat_tool_width_full(&mut self, cx: &mut Context<Self>) {
        self.update_settings(cx, |s| {
            s.agent_chat_tool_width = if s.agent_chat_tool_width.is_some() {
                None
            } else {
                Some(aera_agent_chat::DEFAULT_CUSTOM_CHAT_TOOL_WIDTH)
            };
        });
    }

    pub(crate) fn toggle_agent_chat_smooth_scroll(&mut self, cx: &mut Context<Self>) {
        self.update_settings(cx, |s| {
            s.agent_chat_smooth_scroll = !s.agent_chat_smooth_scroll;
        });
    }

    pub(crate) fn set_agent_system_prompt_mode(
        &mut self,
        mode: aera_agent_chat::AgentSystemPromptMode,
        cx: &mut Context<Self>,
    ) {
        self.update_settings(cx, |s| s.agent_system_prompt_mode = mode);
    }

    pub(crate) fn apply_agent_system_prompt_from_input(&mut self, cx: &mut Context<Self>) {
        let raw = self
            .settings_ui
            .system_prompt_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        self.settings_ui
            .system_prompt_input
            .update(cx, |input, cx| input.set_value(raw.clone(), cx));
        self.update_settings(cx, |s| s.agent_system_prompt = raw);
    }

    pub(crate) fn clear_agent_system_prompt(&mut self, cx: &mut Context<Self>) {
        self.settings_ui
            .system_prompt_input
            .update(cx, |input, cx| input.set_value("", cx));
        self.update_settings(cx, |s| s.agent_system_prompt.clear());
    }

    pub(crate) fn open_settings_for_roles(&mut self, cx: &mut Context<Self>) {
        self.settings_ui.popup_open = true;
        self.settings_ui.search_open = true;
        self.settings_ui
            .search_input
            .update(cx, |input, cx| input.set_value("Agent Roles", cx));
        if self.settings_ui.selected_role_id.is_none()
            && !self.settings_ui.creating_new_role
            && let Some(first_id) = self.settings.agent_roles.first().map(|r| r.id.clone())
        {
            self.select_role_for_editing(&first_id, cx);
        } else {
            cx.notify();
        }
    }

    pub(crate) fn select_role_for_editing(&mut self, role_id: &str, cx: &mut Context<Self>) {
        if !self.settings_ui.creating_new_role
            && self.settings_ui.selected_role_id.as_deref() == Some(role_id)
        {
            self.close_role_editor(cx);
            return;
        }
        let Some(role) = self
            .settings
            .agent_roles
            .iter()
            .find(|r| r.id == role_id)
            .cloned()
        else {
            return;
        };
        self.settings_ui.selected_role_id = Some(role.id);
        self.settings_ui.creating_new_role = false;
        self.settings_ui.role_draft_mode = role.mode;
        self.settings_ui
            .role_name_input
            .update(cx, |input, cx| input.set_value(role.name, cx));
        self.settings_ui
            .role_desc_input
            .update(cx, |input, cx| input.set_value(role.description, cx));
        self.settings_ui
            .role_prompt_input
            .update(cx, |input, cx| input.set_value(role.system_prompt, cx));
        cx.notify();
    }

    pub(crate) fn start_new_role_draft(&mut self, cx: &mut Context<Self>) {
        self.settings_ui.selected_role_id = None;
        self.settings_ui.creating_new_role = true;
        self.settings_ui.role_draft_mode = aera_agent_chat::AgentSystemPromptMode::Append;
        self.settings_ui
            .role_name_input
            .update(cx, |input, cx| input.set_value("", cx));
        self.settings_ui
            .role_desc_input
            .update(cx, |input, cx| input.set_value("", cx));
        self.settings_ui
            .role_prompt_input
            .update(cx, |input, cx| input.set_value("", cx));
        cx.notify();
    }

    pub(crate) fn close_role_editor(&mut self, cx: &mut Context<Self>) {
        self.settings_ui.selected_role_id = None;
        self.settings_ui.creating_new_role = false;
        cx.notify();
    }

    pub(crate) fn set_role_draft_mode(
        &mut self,
        mode: aera_agent_chat::AgentSystemPromptMode,
        cx: &mut Context<Self>,
    ) {
        if self.settings_ui.role_draft_mode != mode {
            self.settings_ui.role_draft_mode = mode;
            cx.notify();
        }
    }

    pub(crate) fn save_role_draft(&mut self, cx: &mut Context<Self>) {
        let name = self
            .settings_ui
            .role_name_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        if name.is_empty() {
            self.settings_ui.status = Some(SettingsStatusMessage {
                text: "Role name cannot be empty".to_string(),
                is_error: true,
            });
            cx.notify();
            return;
        }
        let description = self
            .settings_ui
            .role_desc_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        let system_prompt = self
            .settings_ui
            .role_prompt_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        let mode = self.settings_ui.role_draft_mode;

        if self.settings_ui.creating_new_role {
            let existing_ids: Vec<String> = self
                .settings
                .agent_roles
                .iter()
                .map(|r| r.id.clone())
                .collect();
            let new_id = aera_agent_chat::unique_role_id(&name, &existing_ids);
            let role = aera_agent_chat::AgentRole {
                id: new_id.clone(),
                name: name.clone(),
                description,
                system_prompt,
                mode,
            };
            self.settings_ui.creating_new_role = false;
            self.settings_ui.selected_role_id = Some(new_id);
            self.update_settings(cx, |s| s.agent_roles.push(role));
            self.settings_ui.status = Some(SettingsStatusMessage {
                text: format!("Created role “{name}”"),
                is_error: false,
            });
        } else if let Some(editing_id) = self.settings_ui.selected_role_id.clone() {
            self.update_settings(cx, |s| {
                if let Some(role) = s.agent_roles.iter_mut().find(|r| r.id == editing_id) {
                    role.name.clone_from(&name);
                    role.description = description;
                    role.system_prompt = system_prompt;
                    role.mode = mode;
                }
            });
            self.settings_ui.status = Some(SettingsStatusMessage {
                text: format!("Saved role “{name}”"),
                is_error: false,
            });
        }
        cx.notify();
    }

    pub(crate) fn delete_selected_role(&mut self, cx: &mut Context<Self>) {
        let Some(role_id) = self.settings_ui.selected_role_id.take() else {
            return;
        };
        self.settings_ui.creating_new_role = false;
        self.update_settings(cx, |s| {
            s.agent_roles.retain(|r| r.id != role_id);
        });
        self.settings_ui.status = Some(SettingsStatusMessage {
            text: "Deleted role".to_string(),
            is_error: false,
        });
        cx.notify();
    }

    pub(crate) fn reset_default_roles(&mut self, cx: &mut Context<Self>) {
        self.settings_ui.selected_role_id = None;
        self.settings_ui.creating_new_role = false;
        self.update_settings(cx, |s| {
            s.agent_roles = aera_agent_chat::default_agent_roles();
        });
        self.settings_ui.status = Some(SettingsStatusMessage {
            text: "Restored 4 default roles".to_string(),
            is_error: false,
        });
        cx.notify();
    }

    pub(crate) fn set_agent_dock_bounce(&mut self, mode: DockBounceMode, cx: &mut Context<Self>) {
        self.update_settings(cx, |s| s.agent_dock_bounce = mode);
    }

    pub(crate) fn apply_projects_panel_preset(
        &mut self,
        preset: crate::settings::ProjectsPanelPreset,
        cx: &mut Context<Self>,
    ) {
        self.projects_panel.ui_revision = self.projects_panel.ui_revision.wrapping_add(1);
        self.update_settings(cx, |s| preset.apply(s));
    }

    pub(crate) fn set_projects_indicator_style(
        &mut self,
        style: crate::settings::ProjectsIndicatorStyle,
        cx: &mut Context<Self>,
    ) {
        self.projects_panel.ui_revision = self.projects_panel.ui_revision.wrapping_add(1);
        self.update_settings(cx, |s| s.projects_indicator_style = style);
    }

    pub(crate) fn set_projects_aura_style(
        &mut self,
        style: aera_agent_chat::AuraStyle,
        cx: &mut Context<Self>,
    ) {
        self.projects_panel.ui_revision = self.projects_panel.ui_revision.wrapping_add(1);
        self.update_settings(cx, |s| s.projects_aura_style = style);
    }

    pub(crate) fn set_projects_aura_transition(
        &mut self,
        transition: aera_agent_chat::AuraTransition,
        cx: &mut Context<Self>,
    ) {
        self.projects_panel.ui_revision = self.projects_panel.ui_revision.wrapping_add(1);
        self.update_settings(cx, |s| s.projects_aura_transition = transition);
    }

    pub(crate) fn set_projects_aura_fps(
        &mut self,
        fps: aera_agent_chat::AuraFps,
        cx: &mut Context<Self>,
    ) {
        self.projects_panel.ui_revision = self.projects_panel.ui_revision.wrapping_add(1);
        self.update_settings(cx, |s| s.projects_aura_fps = fps);
    }

    pub(crate) fn set_projects_idle_indicator(
        &mut self,
        indicator: crate::settings::ProjectsIdleIndicator,
        cx: &mut Context<Self>,
    ) {
        self.projects_panel.ui_revision = self.projects_panel.ui_revision.wrapping_add(1);
        self.update_settings(cx, |s| s.projects_idle_indicator = indicator);
    }

    pub(crate) fn step_projects_avatar_size(&mut self, delta: f32, cx: &mut Context<Self>) {
        self.projects_panel.ui_revision = self.projects_panel.ui_revision.wrapping_add(1);
        self.update_settings(cx, |s| s.projects_avatar_size += delta);
    }

    pub(crate) fn reset_projects_avatar_size(&mut self, cx: &mut Context<Self>) {
        self.projects_panel.ui_revision = self.projects_panel.ui_revision.wrapping_add(1);
        self.update_settings(cx, |s| {
            s.projects_avatar_size = crate::settings::DEFAULT_PROJECTS_AVATAR_SIZE;
        });
    }

    pub(crate) fn step_projects_row_padding(&mut self, delta: f32, cx: &mut Context<Self>) {
        self.projects_panel.ui_revision = self.projects_panel.ui_revision.wrapping_add(1);
        self.update_settings(cx, |s| s.projects_row_padding += delta);
    }

    pub(crate) fn reset_projects_row_padding(&mut self, cx: &mut Context<Self>) {
        self.projects_panel.ui_revision = self.projects_panel.ui_revision.wrapping_add(1);
        self.update_settings(cx, |s| {
            s.projects_row_padding = crate::settings::DEFAULT_PROJECTS_ROW_PADDING;
        });
    }

    pub(crate) fn step_projects_row_gap(&mut self, delta: f32, cx: &mut Context<Self>) {
        self.projects_panel.ui_revision = self.projects_panel.ui_revision.wrapping_add(1);
        self.update_settings(cx, |s| s.projects_row_gap += delta);
    }

    pub(crate) fn reset_projects_row_gap(&mut self, cx: &mut Context<Self>) {
        self.projects_panel.ui_revision = self.projects_panel.ui_revision.wrapping_add(1);
        self.update_settings(cx, |s| {
            s.projects_row_gap = crate::settings::DEFAULT_PROJECTS_ROW_GAP;
        });
    }

    pub(crate) fn step_projects_font_size(&mut self, delta: f32, cx: &mut Context<Self>) {
        self.projects_panel.ui_revision = self.projects_panel.ui_revision.wrapping_add(1);
        self.update_settings(cx, |s| s.projects_font_size += delta);
    }

    pub(crate) fn reset_projects_font_size(&mut self, cx: &mut Context<Self>) {
        self.projects_panel.ui_revision = self.projects_panel.ui_revision.wrapping_add(1);
        self.update_settings(cx, |s| {
            s.projects_font_size = crate::settings::DEFAULT_PROJECTS_FONT_SIZE;
        });
    }

    pub(crate) fn set_projects_avatar_position(
        &mut self,
        position: crate::settings::ProjectsAvatarPosition,
        cx: &mut Context<Self>,
    ) {
        self.projects_panel.ui_revision = self.projects_panel.ui_revision.wrapping_add(1);
        self.update_settings(cx, |s| s.projects_avatar_position = position);
    }

    pub(crate) fn set_projects_folder_icon(
        &mut self,
        style: crate::settings::ProjectsFolderIconStyle,
        cx: &mut Context<Self>,
    ) {
        self.projects_panel.ui_revision = self.projects_panel.ui_revision.wrapping_add(1);
        self.update_settings(cx, |s| s.projects_folder_icon = style);
    }

    pub(crate) fn set_projects_folder_icon_position(
        &mut self,
        position: crate::settings::ProjectsAvatarPosition,
        cx: &mut Context<Self>,
    ) {
        self.projects_panel.ui_revision = self.projects_panel.ui_revision.wrapping_add(1);
        self.update_settings(cx, |s| s.projects_folder_icon_position = position);
    }

    pub(crate) fn toggle_projects_show_project_path(&mut self, cx: &mut Context<Self>) {
        self.projects_panel.ui_revision = self.projects_panel.ui_revision.wrapping_add(1);
        self.update_settings(cx, |s| {
            s.projects_show_project_path = !s.projects_show_project_path;
        });
    }

    pub(crate) fn toggle_projects_show_project_count(&mut self, cx: &mut Context<Self>) {
        self.projects_panel.ui_revision = self.projects_panel.ui_revision.wrapping_add(1);
        self.update_settings(cx, |s| {
            s.projects_show_project_count = !s.projects_show_project_count;
        });
    }

    pub(crate) fn set_projects_row_lines(
        &mut self,
        lines: crate::settings::ProjectsRowLines,
        cx: &mut Context<Self>,
    ) {
        self.projects_panel.ui_revision = self.projects_panel.ui_revision.wrapping_add(1);
        self.update_settings(cx, |s| s.projects_row_lines = lines);
    }

    pub(crate) fn toggle_projects_show_status_text(&mut self, cx: &mut Context<Self>) {
        self.projects_panel.ui_revision = self.projects_panel.ui_revision.wrapping_add(1);
        self.update_settings(cx, |s| {
            s.projects_show_status_text = !s.projects_show_status_text;
        });
    }

    pub(crate) fn toggle_projects_show_working_label(&mut self, cx: &mut Context<Self>) {
        self.projects_panel.ui_revision = self.projects_panel.ui_revision.wrapping_add(1);
        self.update_settings(cx, |s| {
            s.projects_show_working_label = !s.projects_show_working_label;
        });
    }

    pub(crate) fn toggle_projects_show_time(&mut self, cx: &mut Context<Self>) {
        self.projects_panel.ui_revision = self.projects_panel.ui_revision.wrapping_add(1);
        self.update_settings(cx, |s| {
            s.projects_show_time = !s.projects_show_time;
        });
    }

    pub(crate) fn toggle_projects_show_turn_diff(&mut self, cx: &mut Context<Self>) {
        self.projects_panel.ui_revision = self.projects_panel.ui_revision.wrapping_add(1);
        self.update_settings(cx, |s| {
            s.projects_show_turn_diff = !s.projects_show_turn_diff;
        });
    }

    pub(crate) fn toggle_projects_sort_active_first(&mut self, cx: &mut Context<Self>) {
        self.projects_panel.ui_revision = self.projects_panel.ui_revision.wrapping_add(1);
        self.update_settings(cx, |s| {
            s.projects_sort_active_first = !s.projects_sort_active_first;
        });
    }

    pub(super) fn handle_agent_attention_requested(
        &self,
        ev: aera_agent_chat::AgentAttentionRequested,
        cx: &mut Context<Self>,
    ) {
        crate::request_macos_dock_bounce(self.settings.agent_dock_bounce);
        if ev.sound_enabled {
            crate::play_attention_sound(ev.reason, cx);
        }
    }

    pub(crate) fn toggle_restore_last_project(&mut self, cx: &mut Context<Self>) {
        self.update_settings(cx, |s| s.restore_last_project = !s.restore_last_project);
    }

    pub(crate) fn toggle_remember_window_bounds(&mut self, cx: &mut Context<Self>) {
        self.update_settings(cx, |s| s.remember_window_bounds = !s.remember_window_bounds);
    }

    pub(super) fn render_settings_button(&self, cx: &mut Context<Self>) -> IconButton {
        let theme = self.theme;
        let open = self.settings_ui.popup_open;
        let color = if open {
            theme.accent
        } else {
            theme.gutter_active_foreground.alpha(0.65)
        };

        IconButton::new(
            "toolbar-settings-button",
            Icon::Settings,
            color,
            theme,
            cx.listener(|this, _, window, cx| this.toggle_settings_popup(Some(window), cx)),
        )
        .icon_size(16.5)
        .frame(24.0, 24.0, 6.0)
        .tooltip(
            format!("Settings ({})", aera_ui::shortcut_label!(",")),
            theme,
        )
    }
}

fn step_optional_chat_width(current: Option<f32>, delta: f32, default_custom: f32) -> f32 {
    match current {
        Some(w) => (w + delta).round().clamp(
            aera_agent_chat::MIN_CHAT_CONTENT_WIDTH,
            aera_agent_chat::MAX_CHAT_CONTENT_WIDTH,
        ),
        None => default_custom,
    }
}
