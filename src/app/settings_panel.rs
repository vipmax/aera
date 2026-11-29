use super::*;

impl AeraApp {
    pub(super) fn settings_panel_slot(&self) -> Option<PanelId> {
        PanelId::ALL
            .into_iter()
            .find(|&id| self.workspace.panel(id).content == Some(PanelContent::Settings))
    }

    pub(super) fn is_settings_panel_visible(&self) -> bool {
        self.settings_panel_slot()
            .is_some_and(|id| self.workspace.panel(id).visible)
    }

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

    pub(super) fn open_or_focus_settings_panel(
        &mut self,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        if let Some(id) = self.settings_panel_slot() {
            if !self.workspace.panel(id).visible {
                self.workspace.toggle(id);
                self.workspace.save();
            }
            self.focus_settings_search(window, cx);
            cx.notify();
            return;
        }
        self.open_settings_in_best_slot(window, cx);
    }

    pub(super) fn toggle_settings_panel(
        &mut self,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        if let Some(id) = self.settings_panel_slot() {
            if self.workspace.panel(id).visible {
                if let Some((ret_id, prev_content, prev_visible)) =
                    self.settings_ui.return_state.take()
                    && ret_id == id
                {
                    match prev_content {
                        Some(prev) => self.workspace.select_content(id, prev),
                        None => self.workspace.clear_content(id),
                    }
                    if self.workspace.panel(id).visible != prev_visible {
                        self.workspace.toggle(id);
                    }
                } else {
                    self.workspace.clear_content(id);
                }
                self.workspace.save();
                cx.notify();
                return;
            }
            self.workspace.toggle(id);
            self.workspace.save();
            self.focus_settings_search(window, cx);
            cx.notify();
            return;
        }
        self.open_settings_in_best_slot(window, cx);
    }

    pub(super) fn open_settings_in_best_slot(
        &mut self,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        let slot = PanelId::ALL
            .into_iter()
            .filter(|&id| {
                self.workspace.panel(id).visible && self.workspace.panel(id).content.is_none()
            })
            .min_by_key(|id| match id {
                PanelId::Center => 0,
                PanelId::Right => 1,
                PanelId::Left => 2,
            })
            .or_else(|| {
                [PanelId::Center, PanelId::Right, PanelId::Left]
                    .into_iter()
                    .find(|&id| self.workspace.panel(id).content.is_none())
            })
            .unwrap_or(PanelId::Center);

        let prev_panel = self.workspace.panel(slot);
        self.settings_ui.return_state = Some((slot, prev_panel.content, prev_panel.visible));
        self.workspace.select_content(slot, PanelContent::Settings);
        if !self.workspace.panel(slot).visible {
            self.workspace.toggle(slot);
        }
        self.workspace.save();
        self.focus_settings_search(window, cx);
        cx.notify();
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

    pub(super) fn apply_settings(&mut self, cx: &mut Context<Self>) {
        self.theme = self.settings.resolved_theme();
        let mb_theme = Arc::new(multibuffer_theme_from(
            self.theme,
            self.settings.editor_font_size,
            self.settings.editor_line_height,
        ));
        self.multibuffer_theme = mb_theme.clone();
        let preview_theme = Arc::new(markdown_preview_theme_from(
            self.theme,
            self.settings.editor_font_size,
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
        let chat_theme = chat_theme_from(self.theme, mb_theme);
        ChatTheme::set_global(chat_theme.clone(), cx);
        let layout_widths = self.settings.chat_layout_widths();
        if let Some(viewer) = &self.image_viewer {
            let theme_for_viewer = chat_theme.clone();
            viewer.update(cx, |v, cx| v.set_theme(theme_for_viewer, cx));
        }
        self.agent_store.update(cx, |store, cx| {
            store.set_theme(chat_theme, cx);
            store.set_layout_widths(layout_widths, cx);
        });

        let term_theme = terminal_theme_from(self.theme);
        let term_font_size = self.settings.terminal_font_size;
        let term_mode: aera_terminal::TerminalDisplayMode =
            self.settings.terminal_default_mode.into();
        let term_shell = self.settings.terminal_shell_override();
        for terminal in self.slots.iter().filter_map(|s| s.terminal.as_ref()) {
            terminal.update(cx, |tp, cx| {
                tp.set_theme(term_theme, cx);
                tp.set_font_size(term_font_size, cx);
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
        if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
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

    pub(crate) fn toggle_restore_last_project(&mut self, cx: &mut Context<Self>) {
        self.update_settings(cx, |s| s.restore_last_project = !s.restore_last_project);
    }

    pub(crate) fn toggle_remember_window_bounds(&mut self, cx: &mut Context<Self>) {
        self.update_settings(cx, |s| s.remember_window_bounds = !s.remember_window_bounds);
    }

    pub(super) fn render_settings_button(&self, cx: &mut Context<Self>) -> IconButton {
        let theme = self.theme;
        let open = self.is_settings_panel_visible();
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
            cx.listener(|this, _, window, cx| this.toggle_settings_panel(Some(window), cx)),
        )
        .icon_size(14.5)
        .frame(22.0, 22.0, 5.0)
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
