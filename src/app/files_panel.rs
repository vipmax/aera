use gpui::ScrollStrategy;

use super::*;
use crate::file_ops;
use crate::files::VisibleFilesSnapshot;

/// Payload carried while dragging a file or folder row inside the Files tree.
/// Uses `Arc<Path>` so initiating or cloning drags incurs zero path heap allocations
/// and fits within a single 64-byte L1 cache line.
#[derive(Clone, Debug)]
pub(super) struct DraggedFileEntry {
    pub(super) full_path: Arc<Path>,
    pub(super) name: gpui::SharedString,
    pub(super) is_dir: bool,
}

const _: () = assert!(std::mem::size_of::<DraggedFileEntry>() <= 64);

/// Floating drag preview chip rendered under the cursor during a Files tree drag.
struct DraggedFilePreview {
    name: gpui::SharedString,
    is_dir: bool,
    theme: &'static Theme,
}

impl gpui::Render for DraggedFilePreview {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let icon: gpui::AnyElement = if self.is_dir {
            crate::icons::render_icon(Icon::Folder, 13.0, self.theme.accent).into_any_element()
        } else {
            aera_file_icons::render_file_icon(&self.name, 13.0, self.theme.gutter_foreground)
        };
        div()
            .px(px(8.0))
            .py(px(4.0))
            .rounded(px(6.0))
            .bg(self.theme.card_bg())
            .border_1()
            .border_color(self.theme.accent.alpha(0.65))
            .shadow_md()
            .flex()
            .items_center()
            .gap(px(6.0))
            .child(icon)
            .child(
                div()
                    .text_xs()
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(self.theme.foreground)
                    .whitespace_nowrap()
                    .child(self.name.clone()),
            )
    }
}

impl AeraApp {
    pub(super) fn toggle_files_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.files.search_open = !self.files.search_open;
        if self.files.search_open {
            let focus = self.files.search_input.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
        } else {
            self.files.search_task = None;
            self.files
                .search_input
                .update(cx, |input, cx| input.set_value("", cx));
            let _ = self.files.tree.set_search_query("");
        }
        cx.notify();
    }

    pub(super) fn spawn_load_file_dirs(&self, dirs: Vec<PathBuf>, cx: &mut Context<Self>) {
        if dirs.is_empty() {
            return;
        }
        let Some(backend) = self.active_project_backend() else {
            return;
        };
        let root_gen = self.files.tree.root_generation();
        let root_dir = self.files.tree.root_dir().map(Path::to_path_buf);
        cx.spawn(async move |this, cx| {
            let loaded = if backend.is_remote() {
                backend.read_dirs_batch(dirs, root_dir).await
            } else {
                cx.background_executor()
                    .spawn(async move { load_directories_batch(dirs, root_dir.as_deref()) })
                    .await
            };
            let _ = this.update(cx, |app, cx| {
                app.files.tree.apply_loaded_dirs(root_gen, loaded);
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn spawn_reload_file_dirs(&mut self, dirs: Vec<PathBuf>, cx: &mut Context<Self>) {
        if dirs.is_empty() {
            self.files.reload_in_flight = false;
            self.files.reload_pending = false;
            return;
        }
        let Some(backend) = self.active_project_backend() else {
            self.files.reload_in_flight = false;
            self.files.reload_pending = false;
            return;
        };
        let root_gen = self.files.tree.root_generation();
        let reload_gen = self.files.tree.reload_generation();
        let root_dir = self.files.tree.root_dir().map(Path::to_path_buf);
        self.files.reload_in_flight = true;
        self.files.reload_pending = false;
        cx.spawn(async move |this, cx| {
            let loaded = if backend.is_remote() {
                backend.read_dirs_batch(dirs, root_dir).await
            } else {
                cx.background_executor()
                    .spawn(async move { load_directories_batch(dirs, root_dir.as_deref()) })
                    .await
            };
            let _ = this.update(cx, |app, cx| {
                if app.files.tree.root_generation() == root_gen
                    && app.files.tree.reload_generation() == reload_gen
                {
                    app.files.reload_in_flight = false;
                }
                if app
                    .files
                    .tree
                    .apply_reloaded_dirs(root_gen, reload_gen, loaded)
                {
                    cx.notify();
                }
                if app.files.reload_pending && app.files.tree.root_generation() == root_gen {
                    app.files.reload_pending = false;
                    app.reload_files_tree(false, cx);
                }
            });
        })
        .detach();
    }

    pub(super) fn set_files_root(&mut self, dir: Option<PathBuf>, cx: &mut Context<Self>) {
        self.files.search_task = None;
        self.files.reload_in_flight = false;
        self.files.reload_pending = false;
        self.files.inline_edit = None;
        self.files.inline_focus_sub = None;
        self.files.selected_target_dir = None;
        self.files.error_message = None;
        if let Some(root_to_load) = self.files.tree.set_root(dir) {
            self.spawn_load_file_dirs(vec![root_to_load], cx);
        } else {
            cx.notify();
        }
    }

    pub(super) fn set_remote_files_root(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        self.files.search_task = None;
        self.files.reload_in_flight = false;
        self.files.reload_pending = false;
        self.files.inline_edit = None;
        self.files.inline_focus_sub = None;
        self.files.selected_target_dir = None;
        self.files.error_message = None;
        if let Some(root_to_load) = self.files.tree.set_remote_root(dir) {
            self.spawn_load_file_dirs(vec![root_to_load], cx);
        } else {
            cx.notify();
        }
    }

    pub(super) fn toggle_files_dir(&mut self, path: &Path, cx: &mut Context<Self>) {
        self.files.selected_target_dir = Some(path.to_path_buf());
        if let Some(dir_to_load) = self.files.tree.toggle_expand(path) {
            self.spawn_load_file_dirs(vec![dir_to_load], cx);
        }
        cx.notify();
    }

    pub(super) fn reload_files_tree(&mut self, ensure_root_expanded: bool, cx: &mut Context<Self>) {
        if !ensure_root_expanded && self.files.reload_in_flight {
            self.files.reload_pending = true;
            return;
        }
        let dirs = self.files.tree.prepare_reload(ensure_root_expanded);
        self.spawn_reload_file_dirs(dirs, cx);

        if let Some(req) = self.files.tree.refresh_search_request() {
            let root_gen = self.files.tree.root_generation();
            self.spawn_files_search(root_gen, req, false, cx);
        }
        if ensure_root_expanded {
            cx.notify();
        }
    }

    pub(super) fn update_files_search_query(&mut self, query: &str, cx: &mut Context<Self>) {
        if let Some(req) = self.files.tree.set_search_query(query) {
            let root_gen = self.files.tree.root_generation();
            cx.notify();
            self.spawn_files_search(root_gen, req, true, cx);
        } else {
            self.files.search_task = None;
            cx.notify();
        }
    }

    pub(super) fn spawn_files_search(
        &mut self,
        root_gen: u64,
        req: FileSearchRequest,
        debounce: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(backend) = self.active_project_backend() else {
            return;
        };
        self.files.search_task = Some(cx.spawn(async move |this, cx| {
            if debounce {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(50))
                    .await;
            }
            let search_gen = req.search_gen;
            let result = if backend.is_remote() {
                backend.search_files(req).await
            } else {
                cx.background_executor()
                    .spawn(async move {
                        search_project_files(&req.root_dir, &req.query_lower, &req.cached_dirs)
                    })
                    .await
            };
            let _ = this.update(cx, |app, cx| {
                app.files
                    .tree
                    .apply_search_result(root_gen, search_gen, result);
                cx.notify();
            });
        }));
    }

    pub(super) fn open_file_context_menu(
        &mut self,
        full_path: PathBuf,
        rel_path: String,
        is_dir: bool,
        is_markdown: bool,
        position: gpui::Point<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.history.context_menu = None;
        self.projects_panel.context_menu = None;
        let is_local = self.active_remote_project.is_none();
        let is_root = self
            .files
            .tree
            .root_dir()
            .is_some_and(|root| root == full_path.as_path());
        self.file_context_menu = Some(Box::new(FileContextMenuState {
            full_path,
            rel_path,
            is_dir,
            is_root,
            is_markdown,
            is_local,
            position,
        }));
        cx.notify();
    }

    pub(super) fn close_file_context_menu(&mut self, cx: &mut Context<Self>) {
        if self.file_context_menu.take().is_some() {
            cx.notify();
        }
    }

    fn default_create_target_dir(&self) -> Option<PathBuf> {
        let root = self.files.tree.root_dir()?;
        if let Some(selected) = &self.files.selected_target_dir
            && selected.starts_with(root)
            && (self.active_remote_project.is_some() || selected.is_dir())
        {
            return Some(selected.clone());
        }
        Some(root.to_path_buf())
    }

    fn clear_files_search_for_inline_edit(&mut self, cx: &mut Context<Self>) {
        if !self.files.tree.search_query().trim().is_empty() {
            self.files.search_task = None;
            self.files
                .search_input
                .update(cx, |input, cx| input.set_value("", cx));
            let _ = self.files.tree.set_search_query("");
        }
    }

    fn scroll_files_panels_to_row(&self, row_idx: usize) {
        for panel_id in PanelId::ALL {
            let panel = self.workspace.panel(panel_id);
            if panel.visible && panel.content == Some(PanelContent::Files) {
                panel
                    .scroll_handle
                    .scroll_to_item(row_idx, ScrollStrategy::Nearest);
            }
        }
    }

    pub(super) fn start_create_file(
        &mut self,
        parent_dir: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.start_inline_create(parent_dir, false, window, cx);
    }

    pub(super) fn start_create_folder(
        &mut self,
        parent_dir: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.start_inline_create(parent_dir, true, window, cx);
    }

    fn start_inline_create(
        &mut self,
        parent_dir: PathBuf,
        is_folder: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.files.tree.root_dir().is_none() {
            return;
        }
        self.file_context_menu = None;
        self.files.error_message = None;
        self.files.inline_focus_sub = None;
        self.clear_files_search_for_inline_edit(cx);

        let dirs_to_load = self.files.tree.expand_ancestors(&parent_dir);
        if !dirs_to_load.is_empty() {
            self.spawn_load_file_dirs(dirs_to_load, cx);
        }

        let placeholder = if is_folder {
            "New folder name..."
        } else {
            "New file name..."
        };
        self.files.inline_input.update(cx, |input, cx| {
            input.set_placeholder(placeholder, cx);
            input.set_value("", cx);
        });

        let snapshot = self.files.tree.visible_snapshot();
        let insert_idx =
            inline_create_insert_index(&snapshot, &parent_dir).map_or(0, |(idx, _)| idx);

        let edit = if is_folder {
            FilesInlineEdit::CreateFolder { parent_dir }
        } else {
            FilesInlineEdit::CreateFile { parent_dir }
        };
        self.files.inline_edit = Some(Box::new(edit));
        self.scroll_files_panels_to_row(insert_idx);

        let focus = self.files.inline_input.focus_handle(cx);
        self.files.inline_focus_sub = Some(cx.on_focus_out(&focus, window, |this, _, _, cx| {
            this.files.inline_focus_sub = None;
            if this.files.inline_edit.is_some() {
                this.commit_files_inline_edit(cx);
            }
        }));
        window.focus(&focus, cx);
        cx.notify();
    }

    pub(super) fn start_rename_entry(
        &mut self,
        target_path: PathBuf,
        is_dir: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .files
            .tree
            .root_dir()
            .is_some_and(|root| root == target_path.as_path())
        {
            return;
        }
        self.file_context_menu = None;
        self.files.error_message = None;
        self.files.inline_focus_sub = None;

        let current_name = target_path
            .file_name()
            .map_or_default(|n| n.to_string_lossy().into_owned());
        let select_range = file_ops::rename_selection_range(&current_name, is_dir);
        self.files.inline_input.update(cx, |input, cx| {
            input.set_placeholder("New name...", cx);
            input.set_value(current_name, cx);
            input.select_range(select_range, cx);
        });
        self.files.inline_edit = Some(Box::new(FilesInlineEdit::Rename {
            target_path: Arc::from(target_path),
            is_dir,
        }));

        let focus = self.files.inline_input.focus_handle(cx);
        self.files.inline_focus_sub = Some(cx.on_focus_out(&focus, window, |this, _, _, cx| {
            this.files.inline_focus_sub = None;
            if this.files.inline_edit.is_some() {
                this.commit_files_inline_edit(cx);
            }
        }));
        window.focus(&focus, cx);
        cx.notify();
    }

    pub(super) fn cancel_files_inline_edit(&mut self, cx: &mut Context<Self>) {
        self.files.inline_focus_sub = None;
        if self.files.inline_edit.take().is_some() {
            cx.notify();
        }
    }

    pub(super) fn commit_files_inline_edit(&mut self, cx: &mut Context<Self>) {
        self.files.inline_focus_sub = None;
        let Some(edit) = self.files.inline_edit.take() else {
            return;
        };
        let raw_name = self.files.inline_input.read(cx).value().trim().to_string();
        if raw_name.is_empty() {
            cx.notify();
            return;
        }

        if self.active_remote_project.is_some() {
            let Some(backend) = self.active_project_backend() else {
                cx.notify();
                return;
            };
            let root_gen = self.files.tree.root_generation();
            cx.spawn(async move |this, cx| match *edit {
                FilesInlineEdit::CreateFile { parent_dir } => {
                    let res = backend.create_file(&parent_dir, &raw_name).await;
                    let _ = this.update(cx, |app, cx| {
                        if app.files.tree.root_generation() != root_gen {
                            return;
                        }
                        match res {
                            Ok(created_path) => app.finish_create_file(&created_path, cx),
                            Err(err) => {
                                app.files.error_message = Some(err.into());
                                cx.notify();
                            }
                        }
                    });
                }
                FilesInlineEdit::CreateFolder { parent_dir } => {
                    let res = backend.create_folder(&parent_dir, &raw_name).await;
                    let _ = this.update(cx, |app, cx| {
                        if app.files.tree.root_generation() != root_gen {
                            return;
                        }
                        match res {
                            Ok(created_dir) => app.finish_create_folder(created_dir, cx),
                            Err(err) => {
                                app.files.error_message = Some(err.into());
                                cx.notify();
                            }
                        }
                    });
                }
                FilesInlineEdit::Rename {
                    target_path,
                    is_dir,
                } => {
                    let res = backend.rename_entry(&target_path, &raw_name).await;
                    let _ = this.update(cx, |app, cx| {
                        if app.files.tree.root_generation() != root_gen {
                            return;
                        }
                        match res {
                            Ok(new_path) => {
                                app.files.error_message = None;
                                if new_path.as_path() != target_path.as_ref() {
                                    app.handle_path_relocated(&target_path, &new_path, is_dir, cx);
                                }
                                cx.notify();
                            }
                            Err(err) => {
                                app.files.error_message = Some(err.into());
                                cx.notify();
                            }
                        }
                    });
                }
            })
            .detach();
            return;
        }
        if self.repo_root.is_none() && self.project_path.is_none() {
            cx.notify();
            return;
        }

        match *edit {
            FilesInlineEdit::CreateFile { parent_dir } => {
                match file_ops::create_file(&parent_dir, &raw_name) {
                    Ok(created_path) => self.finish_create_file(&created_path, cx),
                    Err(err) => {
                        self.files.error_message = Some(err.to_string().into());
                        cx.notify();
                    }
                }
            }
            FilesInlineEdit::CreateFolder { parent_dir } => {
                match file_ops::create_folder(&parent_dir, &raw_name) {
                    Ok(created_dir) => self.finish_create_folder(created_dir, cx),
                    Err(err) => {
                        self.files.error_message = Some(err.to_string().into());
                        cx.notify();
                    }
                }
            }
            FilesInlineEdit::Rename {
                target_path,
                is_dir,
            } => match file_ops::rename_entry(&target_path, &raw_name) {
                Ok(new_path) => {
                    self.files.error_message = None;
                    if new_path.as_path() != target_path.as_ref() {
                        self.handle_path_relocated(&target_path, &new_path, is_dir, cx);
                    }
                    cx.notify();
                }
                Err(err) => {
                    self.files.error_message = Some(err.to_string().into());
                    cx.notify();
                }
            },
        }
    }

    fn finish_create_file(&mut self, created_path: &Path, cx: &mut Context<Self>) {
        self.files.error_message = None;
        if let Some(created_parent) = created_path.parent() {
            self.files.selected_target_dir = Some(created_parent.to_path_buf());
            let _ = self.files.tree.expand_ancestors(created_parent);
        }
        let rel_path = relative_display_path(
            created_path,
            self.repo_root.as_deref(),
            self.project_path.as_deref(),
            self.files.tree.root_dir(),
        );
        self.files.tree.selected_file_path = Some(rel_path);
        self.reload_files_tree(true, cx);
        self.reload_repo(cx);
    }

    fn finish_create_folder(&mut self, created_dir: PathBuf, cx: &mut Context<Self>) {
        self.files.error_message = None;
        let _ = self.files.tree.expand_ancestors(&created_dir);
        self.files.selected_target_dir = Some(created_dir);
        self.reload_files_tree(true, cx);
    }

    pub(super) fn move_file_entry(
        &mut self,
        source: &Path,
        is_dir: bool,
        target_dir: PathBuf,
        cx: &mut Context<Self>,
    ) {
        self.file_context_menu = None;
        self.files.error_message = None;
        if self
            .files
            .tree
            .root_dir()
            .is_some_and(|root| root == source)
        {
            return;
        }
        if self.active_remote_project.is_some() {
            let Some(backend) = self.active_project_backend() else {
                return;
            };
            let root_gen = self.files.tree.root_generation();
            let source_buf = source.to_path_buf();
            cx.spawn(async move |this, cx| {
                let res = backend.move_entry(&source_buf, &target_dir).await;
                let _ = this.update(cx, |app, cx| {
                    if app.files.tree.root_generation() != root_gen {
                        return;
                    }
                    match res {
                        Ok(dest) => {
                            let _ = app.files.tree.expand_ancestors(&target_dir);
                            app.files.selected_target_dir = Some(target_dir);
                            app.handle_path_relocated(&source_buf, &dest, is_dir, cx);
                        }
                        Err(err) => {
                            app.files.error_message = Some(err.into());
                            cx.notify();
                        }
                    }
                });
            })
            .detach();
            return;
        }
        if self.repo_root.is_none() && self.project_path.is_none() {
            return;
        }
        match file_ops::move_entry(source, &target_dir) {
            Ok(dest) => {
                let _ = self.files.tree.expand_ancestors(&target_dir);
                self.files.selected_target_dir = Some(target_dir);
                self.handle_path_relocated(source, &dest, is_dir, cx);
            }
            Err(err) => {
                self.files.error_message = Some(err.to_string().into());
                cx.notify();
            }
        }
    }

    pub(super) fn import_external_paths(
        &mut self,
        sources: Vec<PathBuf>,
        target_dir: PathBuf,
        cx: &mut Context<Self>,
    ) {
        if sources.is_empty() {
            return;
        }
        let remote_backend = if self.active_remote_project.is_some() {
            let Some(backend) = self.active_project_backend() else {
                return;
            };
            Some(backend)
        } else {
            if self.repo_root.is_none() && self.project_path.is_none() {
                return;
            }
            None
        };
        self.file_context_menu = None;
        self.files.error_message = None;
        let root_gen = self.files.tree.root_generation();
        cx.spawn(async move |this, cx| {
            let result = if let Some(backend) = remote_backend {
                backend.import_external_entries(sources, &target_dir).await
            } else {
                let target_for_bg = target_dir.clone();
                cx.background_executor()
                    .spawn(async move {
                        file_ops::copy_external_entries(&sources, &target_for_bg)
                            .map_err(|err| err.to_string())
                    })
                    .await
            };
            let _ = this.update(cx, |app, cx| {
                if app.files.tree.root_generation() != root_gen {
                    return;
                }
                match result {
                    Ok(_) => {
                        app.files.error_message = None;
                        let _ = app.files.tree.expand_ancestors(&target_dir);
                        app.files.selected_target_dir = Some(target_dir);
                        app.reload_files_tree(true, cx);
                        app.reload_repo(cx);
                    }
                    Err(err) => {
                        app.files.error_message = Some(err.into());
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    pub(super) fn trash_file_entry(&mut self, target_path: PathBuf, cx: &mut Context<Self>) {
        self.file_context_menu = None;
        self.files.error_message = None;
        if self
            .files
            .tree
            .root_dir()
            .is_some_and(|root| root == target_path.as_path())
        {
            return;
        }
        let remote_backend = if self.active_remote_project.is_some() {
            let Some(backend) = self.active_project_backend() else {
                return;
            };
            Some(backend)
        } else {
            if self.repo_root.is_none() && self.project_path.is_none() {
                return;
            }
            None
        };
        let root_gen = self.files.tree.root_generation();
        #[cfg(test)]
        let test_trash_dir = self.files.test_trash_dir.clone();

        cx.spawn(async move |this, cx| {
            let result = if let Some(backend) = remote_backend {
                backend.trash_entry(&target_path).await
            } else {
                let target_for_bg = target_path.clone();
                cx.background_executor()
                    .spawn(async move {
                        #[cfg(test)]
                        if let Some(trash_dir) = test_trash_dir {
                            return file_ops::move_to_trash_directory(&target_for_bg, &trash_dir)
                                .map(|_| ())
                                .map_err(|err| err.to_string());
                        }
                        file_ops::move_to_trash(&target_for_bg).map_err(|err| err.to_string())
                    })
                    .await
            };
            let _ = this.update(cx, |app, cx| {
                if app.files.tree.root_generation() != root_gen {
                    return;
                }
                match result {
                    Ok(()) => {
                        app.files.error_message = None;
                        app.handle_path_trashed(&target_path, cx);
                    }
                    Err(err) => {
                        app.files.error_message = Some(err.into());
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn handle_path_relocated(
        &mut self,
        old_path: &Path,
        new_path: &Path,
        is_dir: bool,
        cx: &mut Context<Self>,
    ) {
        if is_dir {
            self.files.tree.remap_expanded_prefix(old_path, new_path);
        }
        if let Some(sel) = self.files.selected_target_dir.clone()
            && let Ok(rel) = sel.strip_prefix(old_path)
        {
            self.files.selected_target_dir = Some(new_path.join(rel));
        }

        let old_rel = relative_display_path(
            old_path,
            self.repo_root.as_deref(),
            self.project_path.as_deref(),
            self.files.tree.root_dir(),
        );
        let new_rel = relative_display_path(
            new_path,
            self.repo_root.as_deref(),
            self.project_path.as_deref(),
            self.files.tree.root_dir(),
        );
        let old_prefix = format!("{old_rel}/");

        // Reconcile Markdown previews referencing the old path.
        let mut preview_reopened_for_target = false;
        for panel_id in PanelId::ALL {
            let preview_match = self.slots[panel_id.index()]
                .markdown_preview
                .as_ref()
                .and_then(|p| {
                    if p.full_path == old_path {
                        Some((new_path.to_path_buf(), new_rel.clone()))
                    } else if let Ok(suffix) = p.full_path.strip_prefix(old_path) {
                        let updated_full = new_path.join(suffix);
                        let updated_rel = relative_display_path(
                            &updated_full,
                            self.repo_root.as_deref(),
                            self.project_path.as_deref(),
                            self.files.tree.root_dir(),
                        );
                        Some((updated_full, updated_rel))
                    } else {
                        None
                    }
                });
            if let Some((updated_full, updated_rel)) = preview_match {
                if is_markdown_path(&updated_rel) {
                    preview_reopened_for_target = true;
                    self.open_markdown_preview_in_panel(panel_id, updated_full, updated_rel, cx);
                } else {
                    self.clear_markdown_preview_in_panel(panel_id, cx);
                }
            }
        }

        // Reconcile open clean files in MultiBuffer.
        let affected_manual: Vec<String> = self
            .files
            .manually_opened
            .iter()
            .filter(|p| p.as_str() == old_rel || p.starts_with(&old_prefix))
            .cloned()
            .collect();
        let was_open_single_file = !is_dir && affected_manual.iter().any(|p| p == &old_rel);
        let mut removed_any = false;
        for stale in affected_manual {
            self.files.manually_opened.remove(&stale);
            self.remote_file_hashes.remove(&stale);
            self.remote_save_conflicts.remove(&stale);
            if Arc::make_mut(&mut self.multi_buffer).remove_file(&stale) {
                removed_any = true;
            }
        }
        if let Some(sel) = self.files.tree.selected_file_path.as_deref() {
            if sel == old_rel {
                self.files.tree.selected_file_path = (!is_dir).then(|| new_rel.clone());
            } else if let Some(suffix) = sel.strip_prefix(&old_prefix) {
                self.files.tree.selected_file_path = Some(format!("{new_rel}/{suffix}"));
            }
        }
        if removed_any {
            self.refresh_display_map(cx);
        }
        if was_open_single_file && !preview_reopened_for_target {
            self.open_file_in_multibuffer(new_path, &new_rel, cx);
        }

        self.reload_files_tree(true, cx);
        self.reload_repo(cx);
    }

    fn handle_path_trashed(&mut self, trashed_path: &Path, cx: &mut Context<Self>) {
        self.files.tree.remove_expanded_prefix(trashed_path);
        if self
            .files
            .selected_target_dir
            .as_deref()
            .is_some_and(|dir| dir.starts_with(trashed_path))
        {
            self.files.selected_target_dir = None;
        }
        if matches!(
            self.files.inline_edit.as_deref(),
            Some(
                FilesInlineEdit::CreateFile { parent_dir }
                    | FilesInlineEdit::CreateFolder { parent_dir }
            ) if parent_dir.starts_with(trashed_path)
        ) || matches!(
            self.files.inline_edit.as_deref(),
            Some(FilesInlineEdit::Rename { target_path, .. }) if target_path.starts_with(trashed_path)
        ) {
            self.files.inline_edit = None;
            self.files.inline_focus_sub = None;
        }

        let trashed_rel = relative_display_path(
            trashed_path,
            self.repo_root.as_deref(),
            self.project_path.as_deref(),
            self.files.tree.root_dir(),
        );
        let trashed_prefix = format!("{trashed_rel}/");

        for panel_id in PanelId::ALL {
            let should_close = self.slots[panel_id.index()]
                .markdown_preview
                .as_ref()
                .is_some_and(|p| p.full_path.starts_with(trashed_path));
            if should_close {
                self.clear_markdown_preview_in_panel(panel_id, cx);
            }
        }

        let affected_manual: Vec<String> = self
            .files
            .manually_opened
            .iter()
            .filter(|p| p.as_str() == trashed_rel || p.starts_with(&trashed_prefix))
            .cloned()
            .collect();
        let mut removed_any = false;
        for stale in affected_manual {
            self.files.manually_opened.remove(&stale);
            self.remote_file_hashes.remove(&stale);
            self.remote_save_conflicts.remove(&stale);
            if Arc::make_mut(&mut self.multi_buffer).remove_file(&stale) {
                removed_any = true;
            }
        }
        if self
            .files
            .tree
            .selected_file_path
            .as_deref()
            .is_some_and(|sel| sel == trashed_rel || sel.starts_with(&trashed_prefix))
        {
            self.files.tree.selected_file_path = None;
        }
        if removed_any {
            self.refresh_display_map(cx);
        }

        self.reload_files_tree(true, cx);
        self.reload_repo(cx);
    }

    pub(super) fn render_files_header_extra(
        &self,
        panel_id: PanelId,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let root_label = self.files.tree.root_name_arc().map_or_else(
            || gpui::SharedString::new_static(""),
            gpui::SharedString::from,
        );
        let can_collapse = self.files.tree.can_collapse_all();
        let can_mutate = self.files.tree.root_dir().is_some();
        let search_color = if self.files.search_open {
            theme.accent
        } else {
            theme.gutter_foreground
        };

        div()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(aera_ui::rem_px(11.0))
                    .text_color(theme.gutter_foreground.alpha(0.8))
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .child(root_label),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap_1()
                    .when(can_mutate, |actions| {
                        actions
                            .child(
                                div()
                                    .debug_selector(|| "files-header-new-file".to_string())
                                    .child(
                                        IconButton::new(
                                            ("files-new-file", panel_id.index()),
                                            Icon::FilePlus,
                                            theme.gutter_foreground,
                                            theme,
                                            cx.listener(|this, _, window, cx| {
                                                if let Some(dir) = this.default_create_target_dir()
                                                {
                                                    this.start_create_file(dir, window, cx);
                                                }
                                            }),
                                        )
                                        .icon_size(13.0)
                                        .frame(22.0, 22.0, 5.0)
                                        .tooltip("New File", theme),
                                    ),
                            )
                            .child(
                                div()
                                    .debug_selector(|| "files-header-new-folder".to_string())
                                    .child(
                                        IconButton::new(
                                            ("files-new-folder", panel_id.index()),
                                            Icon::FolderPlus,
                                            theme.gutter_foreground,
                                            theme,
                                            cx.listener(|this, _, window, cx| {
                                                if let Some(dir) = this.default_create_target_dir()
                                                {
                                                    this.start_create_folder(dir, window, cx);
                                                }
                                            }),
                                        )
                                        .icon_size(13.0)
                                        .frame(22.0, 22.0, 5.0)
                                        .tooltip("New Folder", theme),
                                    ),
                            )
                    })
                    .child(
                        IconButton::new(
                            ("files-collapse-all", panel_id.index()),
                            Icon::CollapseAll,
                            theme.gutter_foreground,
                            theme,
                            cx.listener(|this, _, _, cx| {
                                this.files.tree.collapse_all();
                                cx.notify();
                            }),
                        )
                        .icon_size(13.0)
                        .frame(22.0, 22.0, 5.0)
                        .disabled(!can_collapse)
                        .debug_selector("files-header-collapse-all")
                        .tooltip("Collapse All", theme),
                    )
                    .child(
                        IconButton::new(
                            ("files-refresh", panel_id.index()),
                            Icon::Refresh,
                            theme.gutter_foreground,
                            theme,
                            cx.listener(|this, _, _, cx| {
                                this.reload_files_tree(true, cx);
                            }),
                        )
                        .icon_size(13.0)
                        .frame(22.0, 22.0, 5.0)
                        .tooltip("Refresh", theme),
                    )
                    .child(
                        IconButton::new(
                            ("files-search", panel_id.index()),
                            Icon::Search,
                            search_color,
                            theme,
                            cx.listener(|this, _, window, cx| {
                                this.toggle_files_search(window, cx);
                            }),
                        )
                        .icon_size(13.0)
                        .frame(22.0, 22.0, 5.0)
                        .tooltip("Filter Files", theme),
                    ),
            )
    }

    pub(super) fn render_files_search_bar(
        &self,
        panel_id: PanelId,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let theme = self.theme;
        let border_color = theme.gutter_foreground.alpha(0.22);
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
                            .child(self.files.search_input.clone()),
                    )
                    .child(
                        IconButton::new(
                            ("files-search-close", panel_id.index()),
                            Icon::Close,
                            theme.fold_placeholder_foreground,
                            theme,
                            cx.listener(|this, _, window, cx| {
                                this.toggle_files_search(window, cx);
                            }),
                        )
                        .icon_size(11.0)
                        .frame(18.0, 18.0, 4.0),
                    ),
            )
            .into_any_element()
    }

    fn render_files_error_banner(
        &self,
        panel_id: PanelId,
        message: gpui::SharedString,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let theme = self.theme;
        let danger = theme.diff_deleted_gutter;
        div()
            .w_full()
            .px_2()
            .py_1()
            .bg(danger.alpha(0.14))
            .border_b_1()
            .border_color(danger.alpha(0.32))
            .flex()
            .items_center()
            .justify_between()
            .gap_1p5()
            .debug_selector(|| "files-error-banner".to_string())
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(aera_ui::rem_px(11.0))
                    .text_color(danger)
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .child(message),
            )
            .child(
                IconButton::new(
                    ("files-error-dismiss", panel_id.index()),
                    Icon::Close,
                    danger,
                    theme,
                    cx.listener(|this, _, _, cx| {
                        this.files.error_message = None;
                        cx.notify();
                    }),
                )
                .icon_size(10.0)
                .frame(16.0, 16.0, 4.0),
            )
            .into_any_element()
    }

    pub(super) fn render_files_tree(
        &self,
        panel_id: PanelId,
        scroll_handle: &gpui::UniformListScrollHandle,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let root_dir = self.files.tree.root_path_arc();
        let search_bar = self
            .files
            .search_open
            .then(|| self.render_files_search_bar(panel_id, cx));
        let error_banner = self
            .files
            .error_message
            .clone()
            .map(|msg| self.render_files_error_banner(panel_id, msg, cx));
        let snapshot = self.files.tree.visible_snapshot();
        let is_searching = !self.files.tree.search_query().trim().is_empty();

        let inline_create = match self.files.inline_edit.as_deref() {
            Some(FilesInlineEdit::CreateFile { parent_dir }) => Some((
                inline_create_insert_index(&snapshot, parent_dir).unwrap_or((0, 0)),
                false,
            )),
            Some(FilesInlineEdit::CreateFolder { parent_dir }) => Some((
                inline_create_insert_index(&snapshot, parent_dir).unwrap_or((0, 0)),
                true,
            )),
            _ => None,
        };
        let rename_target = match self.files.inline_edit.as_deref() {
            Some(FilesInlineEdit::Rename { target_path, .. }) => Some(Arc::clone(target_path)),
            _ => None,
        };
        let inline_input = self.files.inline_input.clone();
        let inline_draft_name = inline_create
            .is_some()
            .then(|| self.files.inline_input.read(cx).value().trim().to_string());

        let total_rows = snapshot.len() + usize::from(inline_create.is_some());

        let list_body = if snapshot.is_empty() && inline_create.is_none() {
            render_files_empty_state(root_dir.is_none(), is_searching, theme)
        } else {
            let app_entity = cx.entity().clone();
            let scroll_for_canvas = scroll_handle.clone();
            let git_status_map: HashMap<Arc<str>, GitChangeStatus> = self
                .changes
                .git_files
                .iter()
                .map(|f| (Arc::clone(&f.path), f.status))
                .collect();
            let open_file_paths: HashSet<Arc<str>> = self
                .multi_buffer
                .excerpts
                .iter()
                .map(|e| Arc::clone(&e.file_path))
                .collect();
            let previewed_file_paths: HashSet<String> = PanelId::ALL
                .into_iter()
                .filter(|&id| {
                    self.workspace.panel(id).visible
                        && self.workspace.panel(id).content == Some(PanelContent::Editor)
                })
                .filter_map(|id| self.slots[id.index()].markdown_preview.as_ref())
                .map(|p| p.rel_path.clone())
                .collect();
            let selected_file_path = self.files.tree.selected_file_path.clone();
            let repo_root = self.repo_root.clone();
            let canonical_repo_root = self.canonical_repo_root.clone();
            let repo_path_mode = self
                .files
                .tree
                .repo_path_mode(repo_root.as_deref(), canonical_repo_root.as_deref());
            let tree_root_for_rows = root_dir.clone();
            let is_conversations_root = self.is_in_conversations();

            div()
                .relative()
                .flex_1()
                .min_h_0()
                .w_full()
                .child(
                    uniform_list(
                        ("files-tree", panel_id.index()),
                        total_rows,
                        move |range, _window, _cx| {
                            range
                                .filter_map(|visual_idx| {
                                    if let Some(((insert_idx, level), is_folder)) = inline_create
                                        && visual_idx == insert_idx
                                    {
                                        return Some(render_inline_create_row(
                                            level,
                                            is_folder,
                                            inline_draft_name.as_deref().unwrap_or(""),
                                            inline_input.clone(),
                                            theme,
                                        ));
                                    }
                                    let row_idx = match inline_create {
                                        Some(((insert_idx, _), _)) if visual_idx > insert_idx => {
                                            visual_idx - 1
                                        }
                                        _ => visual_idx,
                                    };
                                    let row = *snapshot.rows().get(row_idx)?;
                                    let entry = snapshot.entry(row.entry)?;
                                    let is_dir = row.is_directory();
                                    let is_root = row.level == 0
                                        && is_dir
                                        && tree_root_for_rows
                                            .as_deref()
                                            .is_some_and(|root| root == entry.full_path.as_ref());
                                    let is_renaming = rename_target
                                        .as_deref()
                                        .is_some_and(|t| t == entry.full_path.as_ref());
                                    let rel_path = if is_dir {
                                        RowRelPath::None
                                    } else {
                                        match &repo_path_mode {
                                            RepoPathMode::TreeRelative => {
                                                RowRelPath::Shared(Arc::clone(&entry.relative_path))
                                            }
                                            RepoPathMode::Prefix(prefix) => {
                                                if entry.relative_path.is_empty() {
                                                    RowRelPath::Shared(Arc::clone(prefix))
                                                } else {
                                                    RowRelPath::Owned(format!(
                                                        "{prefix}/{}",
                                                        entry.relative_path
                                                    ))
                                                }
                                            }
                                            RepoPathMode::StripFromFullPath => {
                                                match repo_relative_path(
                                                    entry.full_path.as_ref(),
                                                    entry.relative_path.as_ref(),
                                                    repo_root.as_deref(),
                                                    canonical_repo_root.as_deref(),
                                                ) {
                                                    std::borrow::Cow::Borrowed(_) => {
                                                        RowRelPath::Shared(Arc::clone(
                                                            &entry.relative_path,
                                                        ))
                                                    }
                                                    std::borrow::Cow::Owned(s) => {
                                                        RowRelPath::Owned(s)
                                                    }
                                                }
                                            }
                                        }
                                    };
                                    let rel_str = rel_path.as_str();
                                    let git_status = if is_dir {
                                        None
                                    } else {
                                        git_status_map.get(rel_str).copied()
                                    };
                                    let is_open = !is_dir && open_file_paths.contains(rel_str);
                                    let is_previewed =
                                        !is_dir && previewed_file_paths.contains(rel_str);
                                    let is_selected =
                                        !is_dir && selected_file_path.as_deref() == Some(rel_str);
                                    let mut visual_flags = FileRowVisualFlags::EMPTY;
                                    visual_flags.set(FileRowVisualFlags::IS_OPEN, is_open);
                                    visual_flags
                                        .set(FileRowVisualFlags::IS_PREVIEWED, is_previewed);
                                    visual_flags.set(FileRowVisualFlags::IS_SELECTED, is_selected);
                                    visual_flags
                                        .set(FileRowVisualFlags::IS_SEARCHING, is_searching);
                                    visual_flags.set(FileRowVisualFlags::IS_ROOT, is_root);
                                    visual_flags.set(FileRowVisualFlags::IS_RENAMING, is_renaming);
                                    visual_flags.set(
                                        FileRowVisualFlags::IS_CONVERSATIONS_ROOT,
                                        is_root && is_conversations_root,
                                    );
                                    Some(render_file_tree_row(
                                        panel_id,
                                        row_idx,
                                        row,
                                        entry,
                                        rel_path,
                                        FileRowVisuals {
                                            git_status,
                                            flags: visual_flags,
                                        },
                                        is_renaming.then(|| inline_input.clone()),
                                        theme,
                                        app_entity.clone(),
                                    ))
                                })
                                .collect()
                        },
                    )
                    .h_full()
                    .w_full()
                    .track_scroll(scroll_handle),
                )
                .child(OverlayScrollbar::uniform(
                    ("files-scrollbar", panel_id.index()),
                    scroll_for_canvas,
                    self.theme.foreground.alpha(0.30).into(),
                ))
                .into_any_element()
        };

        let accent = theme.accent;

        div()
            .id(("files-panel-drop-root", panel_id.index()))
            .size_full()
            .flex()
            .flex_col()
            .when_some(root_dir, |container, drop_root| {
                let can_drop_root = Arc::clone(&drop_root);
                let drag_over_root = Arc::clone(&drop_root);
                let drop_internal_root = Arc::clone(&drop_root);
                let drop_external_root = Arc::clone(&drop_root);
                let ctx_root = drop_root;
                container
                    .can_drop(move |dragged, _, _| {
                        if let Some(entry) = dragged.downcast_ref::<DraggedFileEntry>() {
                            return file_ops::can_move_entry_fast(&entry.full_path, &can_drop_root);
                        }
                        if let Some(external) = dragged.downcast_ref::<ExternalPaths>() {
                            // Let dropping a single directory onto the empty window/panel background
                            // continue to open it as a project; copy files or multi-selections into root.
                            return accepts_external_root_drop(external.paths());
                        }
                        false
                    })
                    .drag_over::<DraggedFileEntry>(move |style, dragged, _, _| {
                        if file_ops::can_move_entry_fast(&dragged.full_path, &drag_over_root) {
                            style.bg(accent.alpha(0.06))
                        } else {
                            style
                        }
                    })
                    .drag_over::<ExternalPaths>(move |style, external, _, _| {
                        if accepts_external_root_drop(external.paths()) {
                            style.bg(accent.alpha(0.06))
                        } else {
                            style
                        }
                    })
                    .on_drop(cx.listener(move |this, dragged: &DraggedFileEntry, _, cx| {
                        cx.stop_propagation();
                        this.move_file_entry(
                            &dragged.full_path,
                            dragged.is_dir,
                            drop_internal_root.to_path_buf(),
                            cx,
                        );
                    }))
                    .on_drop(cx.listener(move |this, external: &ExternalPaths, _, cx| {
                        if !accepts_external_root_drop(external.paths()) {
                            return;
                        }
                        cx.stop_propagation();
                        this.import_external_paths(
                            external.paths().to_vec(),
                            drop_external_root.to_path_buf(),
                            cx,
                        );
                    }))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, ev: &gpui::MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            this.open_file_context_menu(
                                ctx_root.to_path_buf(),
                                String::new(),
                                true,
                                false,
                                ev.position,
                                cx,
                            );
                        }),
                    )
            })
            .when_some(search_bar, gpui::ParentElement::child)
            .when_some(error_banner, gpui::ParentElement::child)
            .child(list_body)
            .into_any_element()
    }
}

fn accepts_external_root_drop(paths: &[PathBuf]) -> bool {
    !(paths.is_empty() || (paths.len() == 1 && paths[0].is_dir()))
}

fn inline_create_insert_index(
    snapshot: &VisibleFilesSnapshot,
    parent_dir: &Path,
) -> Option<(usize, u16)> {
    for (idx, row) in snapshot.rows().iter().enumerate() {
        if let Some(entry) = snapshot.entry(row.entry)
            && entry.is_directory
            && entry.full_path.as_ref() == parent_dir
        {
            return Some((idx + 1, row.level.saturating_add(1)));
        }
    }
    None
}

fn render_inline_create_row(
    level: u16,
    is_folder: bool,
    draft_name: &str,
    inline_input: Entity<TextInput>,
    theme: &'static Theme,
) -> gpui::Div {
    let indent_px = f32::from(level.min(32)) * 14.0;
    let file_leaf = draft_name.rsplit(['/', '\\']).next().unwrap_or("").trim();
    let has_known_file_icon = !file_leaf.is_empty()
        && !matches!(
            aera_file_icons::resolve_file_icon(file_leaf).kind,
            aera_file_icons::FileIconKind::Mono {
                icon: aera_file_icons::MonoIcon::File,
                color: None,
            }
        );
    let row_icon: gpui::AnyElement = if is_folder {
        crate::icons::render_icon(Icon::Folder, 14.0, theme.accent.alpha(0.85)).into_any_element()
    } else if has_known_file_icon {
        aera_file_icons::render_file_icon(file_leaf, 14.0, theme.gutter_foreground)
    } else {
        crate::icons::render_icon(Icon::FilePlus, 14.0, theme.accent.alpha(0.85)).into_any_element()
    };
    let selector = if is_folder {
        "files-inline-create-folder"
    } else {
        "files-inline-create-file"
    };

    div().w_full().px(px(4.0)).child(
        div()
            .id("files-inline-create-row")
            .debug_selector(move || selector.to_string())
            .h(aera_ui::rem_px(26.0))
            .w_full()
            .px(px(6.0))
            .rounded(px(5.0))
            .bg(theme.row_selected_bg())
            .flex()
            .items_center()
            .gap_1p5()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .when(indent_px > 0.0, |el| {
                el.child(div().w(px(indent_px)).flex_shrink_0())
            })
            .child(row_icon)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .px(px(3.0))
                    .rounded(px(4.0))
                    .bg(theme.row_alt_bg())
                    .border_1()
                    .border_color(theme.accent.alpha(0.65))
                    .child(inline_input),
            ),
    )
}

enum RowRelPath {
    None,
    Shared(Arc<str>),
    Owned(String),
}

impl RowRelPath {
    #[inline]
    fn as_str(&self) -> &str {
        match self {
            Self::None => "",
            Self::Shared(s) => s.as_ref(),
            Self::Owned(s) => s.as_str(),
        }
    }

    fn into_shared(self) -> Arc<str> {
        match self {
            Self::None => Arc::from(""),
            Self::Shared(s) => s,
            Self::Owned(s) => Arc::from(s.as_str()),
        }
    }
}

/// Compact bitflags packing 7 row visual booleans into a single byte.
#[derive(Clone, Copy, Default)]
struct FileRowVisualFlags(u8);

impl FileRowVisualFlags {
    const EMPTY: Self = Self(0);
    const IS_OPEN: u8 = 1 << 0;
    const IS_PREVIEWED: u8 = 1 << 1;
    const IS_SELECTED: u8 = 1 << 2;
    const IS_SEARCHING: u8 = 1 << 3;
    const IS_ROOT: u8 = 1 << 4;
    const IS_RENAMING: u8 = 1 << 5;
    const IS_CONVERSATIONS_ROOT: u8 = 1 << 6;

    #[inline]
    const fn set(&mut self, bit: u8, enabled: bool) {
        if enabled {
            self.0 |= bit;
        }
    }
}

/// 2-byte cache-compact visual state passed to each visible file tree row.
#[derive(Clone, Copy)]
struct FileRowVisuals {
    git_status: Option<GitChangeStatus>,
    flags: FileRowVisualFlags,
}

const _: () = assert!(std::mem::size_of::<FileRowVisuals>() == 2);

impl FileRowVisuals {
    #[inline]
    const fn is_open(self) -> bool {
        (self.flags.0 & FileRowVisualFlags::IS_OPEN) != 0
    }

    #[inline]
    const fn is_previewed(self) -> bool {
        (self.flags.0 & FileRowVisualFlags::IS_PREVIEWED) != 0
    }

    #[inline]
    const fn is_selected(self) -> bool {
        (self.flags.0 & FileRowVisualFlags::IS_SELECTED) != 0
    }

    #[inline]
    const fn is_searching(self) -> bool {
        (self.flags.0 & FileRowVisualFlags::IS_SEARCHING) != 0
    }

    #[inline]
    const fn is_root(self) -> bool {
        (self.flags.0 & FileRowVisualFlags::IS_ROOT) != 0
    }

    #[inline]
    const fn is_renaming(self) -> bool {
        (self.flags.0 & FileRowVisualFlags::IS_RENAMING) != 0
    }

    #[inline]
    const fn is_conversations_root(self) -> bool {
        (self.flags.0 & FileRowVisualFlags::IS_CONVERSATIONS_ROOT) != 0
    }
}

fn render_files_empty_state(no_root: bool, is_searching: bool, theme: &Theme) -> gpui::AnyElement {
    let msg = if no_root {
        "No project open"
    } else if is_searching {
        "No matching files"
    } else {
        "Empty directory"
    };
    div()
        .flex_1()
        .w_full()
        .flex()
        .items_center()
        .justify_center()
        .text_sm()
        .text_color(theme.gutter_foreground)
        .child(msg)
        .into_any_element()
}

pub(super) fn git_status_color(status: GitChangeStatus, theme: &Theme) -> gpui::Rgba {
    match status {
        GitChangeStatus::Added => theme.diff_added_gutter,
        GitChangeStatus::Deleted => theme.diff_deleted_gutter,
        GitChangeStatus::Modified | GitChangeStatus::Renamed => theme.diff_modified_gutter,
    }
}

fn render_file_row_badges(visuals: FileRowVisuals, theme: &Theme) -> gpui::Div {
    div()
        .flex_shrink_0()
        .pr(px(4.0))
        .flex()
        .items_center()
        .gap_1p5()
        .when(visuals.is_open(), |trailing| {
            trailing.child(div().size(px(5.0)).rounded_full().bg(theme.accent))
        })
        .when_some(visuals.git_status, |trailing, status| {
            let badge_color = git_status_color(status, theme);
            trailing.child(
                div()
                    .px(px(4.0))
                    .py(px(1.0))
                    .rounded(px(3.0))
                    .bg(badge_color.alpha(0.14))
                    .text_size(aera_ui::rem_px(10.0))
                    .font_weight(gpui::FontWeight::BOLD)
                    .text_color(badge_color)
                    .child(status.badge()),
            )
        })
}

fn render_file_row_label(
    name: gpui::SharedString,
    search_parent: Option<String>,
    name_weight: gpui::FontWeight,
    name_color: gpui::Rgba,
    theme: &Theme,
) -> gpui::Div {
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .items_center()
        .gap_1p5()
        .child(
            div()
                .text_xs()
                .font_weight(name_weight)
                .text_color(name_color)
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .child(name),
        )
        .when_some(search_parent, |el, parent| {
            el.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(aera_ui::rem_px(10.5))
                    .text_color(theme.gutter_foreground.alpha(0.75))
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .child(parent),
            )
        })
}

#[allow(clippy::too_many_arguments)]
fn render_file_tree_row(
    panel_id: PanelId,
    row_idx: usize,
    row: VisibleFileRow,
    entry: &FileEntry,
    rel_path: RowRelPath,
    visuals: FileRowVisuals,
    rename_input: Option<Entity<TextInput>>,
    theme: &'static Theme,
    app_handle: Entity<AeraApp>,
) -> gpui::Div {
    let hover_bg = theme.row_hover_bg();
    let row_bg = if visuals.is_selected() || visuals.is_renaming() {
        theme.row_selected_bg()
    } else {
        theme.panel_bg()
    };
    let indent_px = f32::from(row.level.min(32)) * 14.0;
    let is_dir = row.is_directory();
    let row_icon: gpui::AnyElement = if is_dir {
        let icon = if row.is_expanded() {
            Icon::FolderOpen
        } else {
            Icon::Folder
        };
        crate::icons::render_icon(icon, 14.0, theme.accent.alpha(0.85)).into_any_element()
    } else {
        aera_file_icons::render_file_icon(&entry.name, 14.0, theme.gutter_foreground)
    };
    let name_color = if !is_dir && let Some(status) = visuals.git_status {
        git_status_color(status, theme)
    } else {
        theme.foreground
    };
    let name_weight = if (is_dir && row.level == 0) || visuals.is_selected() {
        gpui::FontWeight::SEMIBOLD
    } else {
        gpui::FontWeight::NORMAL
    };
    let search_parent = visuals
        .is_searching()
        .then(|| {
            entry
                .relative_path
                .rsplit_once('/')
                .map(|(dir, _)| dir.to_string())
                .filter(|dir| !dir.is_empty())
        })
        .flatten();
    let full_path = Arc::clone(&entry.full_path);
    let name = if visuals.is_conversations_root() {
        gpui::SharedString::new_static("Conversations")
    } else {
        gpui::SharedString::from(Arc::clone(&entry.name))
    };
    let can_preview_md = !is_dir && is_markdown_path(&entry.name);
    let (md_rel_path, ctx_rel_path, click_rel_path) = if is_dir {
        (None, Arc::clone(&entry.relative_path), rel_path)
    } else {
        let shared = rel_path.into_shared();
        let md = can_preview_md.then(|| Arc::clone(&shared));
        (md, Arc::clone(&shared), RowRelPath::Shared(shared))
    };
    let row_item_id = panel_id.index() * 100_000 + row_idx;
    let can_drag = !visuals.is_root() && !visuals.is_renaming();
    let enable_drop = !visuals.is_renaming() && (is_dir || full_path.parent().is_some());
    let accent = theme.accent;

    div().w_full().px(px(4.0)).child(
        div()
            .id(("file-tree-row", row_item_id))
            .h(aera_ui::rem_px(26.0))
            .w_full()
            .px(px(6.0))
            .rounded(px(5.0))
            .bg(row_bg)
            .when(visuals.is_renaming(), |el| {
                el.debug_selector(|| "files-inline-rename-row".to_string())
            })
            .flex()
            .items_center()
            .justify_between()
            .gap_1p5()
            .cursor(CursorStyle::PointingHand)
            .when(!visuals.is_renaming(), |el| {
                el.hover(move |style| style.bg(hover_bg))
            })
            .when(can_drag, |el| {
                let drag_payload = DraggedFileEntry {
                    full_path: Arc::clone(&full_path),
                    name: name.clone(),
                    is_dir,
                };
                el.on_drag(drag_payload, move |dragged, _, _, cx| {
                    cx.new(|_| DraggedFilePreview {
                        name: dragged.name.clone(),
                        is_dir: dragged.is_dir,
                        theme,
                    })
                })
            })
            .when(enable_drop, |el| {
                let can_drop_path = Arc::clone(&full_path);
                let drag_over_path = Arc::clone(&full_path);
                let drop_app_internal = app_handle.clone();
                let drop_path_internal = Arc::clone(&full_path);
                let drop_app_external = app_handle.clone();
                let drop_path_external = Arc::clone(&full_path);
                let highlight_bg = if is_dir {
                    accent.alpha(0.18)
                } else {
                    accent.alpha(0.10)
                };
                el.can_drop(move |dragged, _, _| {
                    let target_dir = if is_dir {
                        can_drop_path.as_ref()
                    } else if let Some(parent) = can_drop_path.parent() {
                        parent
                    } else {
                        return false;
                    };
                    if let Some(d) = dragged.downcast_ref::<DraggedFileEntry>() {
                        return file_ops::can_move_entry_fast(&d.full_path, target_dir);
                    }
                    if let Some(ext) = dragged.downcast_ref::<ExternalPaths>() {
                        return !ext.paths().is_empty();
                    }
                    false
                })
                .drag_over::<DraggedFileEntry>(move |style, dragged, _, _| {
                    let target_dir = if is_dir {
                        Some(drag_over_path.as_ref())
                    } else {
                        drag_over_path.parent()
                    };
                    if target_dir
                        .is_some_and(|dir| file_ops::can_move_entry_fast(&dragged.full_path, dir))
                    {
                        if is_dir {
                            style
                                .bg(highlight_bg)
                                .border_1()
                                .border_color(accent.alpha(0.65))
                        } else {
                            style.bg(highlight_bg)
                        }
                    } else {
                        style
                    }
                })
                .drag_over::<ExternalPaths>(move |style, ext, _, _| {
                    if ext.paths().is_empty() {
                        style
                    } else if is_dir {
                        style
                            .bg(highlight_bg)
                            .border_1()
                            .border_color(accent.alpha(0.65))
                    } else {
                        style.bg(highlight_bg)
                    }
                })
                .on_drop(move |dragged: &DraggedFileEntry, _, cx| {
                    let Some(target_dir) = (if is_dir {
                        Some(drop_path_internal.to_path_buf())
                    } else {
                        drop_path_internal.parent().map(Path::to_path_buf)
                    }) else {
                        return;
                    };
                    cx.stop_propagation();
                    drop_app_internal.update(cx, |this, cx| {
                        this.move_file_entry(&dragged.full_path, dragged.is_dir, target_dir, cx);
                    });
                })
                .on_drop(move |external: &ExternalPaths, _, cx| {
                    let Some(target_dir) = (if is_dir {
                        Some(drop_path_external.to_path_buf())
                    } else {
                        drop_path_external.parent().map(Path::to_path_buf)
                    }) else {
                        return;
                    };
                    cx.stop_propagation();
                    let paths = external.paths().to_vec();
                    drop_app_external.update(cx, |this, cx| {
                        this.import_external_paths(paths, target_dir, cx);
                    });
                })
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .when(indent_px > 0.0, |el| {
                        el.child(div().w(px(indent_px)).flex_shrink_0())
                    })
                    .child(row_icon)
                    .child(if let Some(input) = rename_input {
                        div()
                            .flex_1()
                            .min_w_0()
                            .px(px(3.0))
                            .rounded(px(4.0))
                            .bg(theme.row_alt_bg())
                            .border_1()
                            .border_color(accent.alpha(0.65))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                            .child(input)
                    } else {
                        render_file_row_label(name, search_parent, name_weight, name_color, theme)
                    }),
            )
            .when(
                !visuals.is_renaming()
                    && (can_preview_md
                        || (!is_dir && (visuals.is_open() || visuals.git_status.is_some()))),
                |el| {
                    el.child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap_1()
                            .when_some(md_rel_path.as_ref(), |trailing, preview_rel_path| {
                                let preview_app = app_handle.clone();
                                let preview_full_path = Arc::clone(&full_path);
                                let preview_rel_path = Arc::clone(preview_rel_path);
                                let preview_selector =
                                    format!("file-tree-preview-{preview_rel_path}");
                                let eye_color = if visuals.is_previewed() {
                                    theme.accent
                                } else {
                                    theme.gutter_foreground.alpha(0.75)
                                };
                                trailing.child(
                                    div()
                                        .flex_shrink_0()
                                        .debug_selector(move || preview_selector.clone())
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation();
                                        })
                                        .child(
                                            IconButton::new(
                                                ("file-tree-preview", row_item_id),
                                                Icon::Eye,
                                                eye_color,
                                                theme,
                                                move |_, _, cx| {
                                                    cx.stop_propagation();
                                                    preview_app.update(cx, |this, cx| {
                                                        this.close_file_context_menu(cx);
                                                        this.open_markdown_preview(
                                                            preview_full_path.to_path_buf(),
                                                            preview_rel_path.to_string(),
                                                            cx,
                                                        );
                                                    });
                                                },
                                            )
                                            .icon_size(13.0)
                                            .frame(20.0, 20.0, 4.0)
                                            .tooltip("Preview Markdown", theme),
                                        ),
                                )
                            })
                            .when(
                                !is_dir && (visuals.is_open() || visuals.git_status.is_some()),
                                |trailing| trailing.child(render_file_row_badges(visuals, theme)),
                            ),
                    )
                },
            )
            .when(!visuals.is_renaming(), |el| {
                let ctx_app = app_handle.clone();
                let ctx_full_path = Arc::clone(&full_path);
                let click_app = app_handle;
                let click_full_path = full_path;
                el.on_mouse_down(MouseButton::Right, move |ev, _, cx| {
                    cx.stop_propagation();
                    ctx_app.update(cx, |this, cx| {
                        this.open_file_context_menu(
                            ctx_full_path.to_path_buf(),
                            ctx_rel_path.to_string(),
                            is_dir,
                            can_preview_md,
                            ev.position,
                            cx,
                        );
                    });
                })
                .on_click(move |_, _, cx| {
                    click_app.update(cx, |this, cx| {
                        this.close_file_context_menu(cx);
                        if is_dir {
                            this.toggle_files_dir(click_full_path.as_ref(), cx);
                        } else {
                            this.files.selected_target_dir =
                                click_full_path.parent().map(Path::to_path_buf);
                            this.open_file_in_multibuffer(
                                click_full_path.as_ref(),
                                click_rel_path.as_str(),
                                cx,
                            );
                        }
                    });
                })
            }),
    )
}
