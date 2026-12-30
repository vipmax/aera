use super::*;

pub(super) fn render_folder_menu<
    V: 'static,
    T: Fn(&mut V, FolderMenuAction, &mut Window, &mut Context<V>) + Copy + 'static,
>(
    tab_id: u64,
    cwd: &Path,
    state: &BlockViewState,
    theme: TerminalTheme,
    on_folder_action: T,
    cx: &mut Context<V>,
) -> impl IntoElement + use<V, T> {
    let has_parent = cwd.parent().is_some();
    let subfolders_count = state.cached_subfolders.len();
    let active_sub = state.folder_submenu;

    let menu_item = |id: (&'static str, u64),
                     label: String,
                     action: FolderMenuAction,
                     has_chevron: bool,
                     enabled: bool| {
        let row_bg = if matches!(
            (&action, active_sub),
            (FolderMenuAction::OpenSubmenu(Some(s1)), Some(s2)) if *s1 == s2
        ) {
            theme.foreground.alpha(0.09)
        } else {
            gpui::transparent_black().into()
        };

        div()
            .id(id)
            .w_full()
            .px(px(10.0))
            .py(px(5.0))
            .rounded(px(5.0))
            .bg(row_bg)
            .when(enabled, |el| {
                el.hover(|s| s.bg(theme.foreground.alpha(0.09)))
                    .cursor(CursorStyle::PointingHand)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            on_folder_action(this, action.clone(), window, cx);
                        }),
                    )
            })
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .child(
                div()
                    .text_size(aera_ui::rem_px(11.5))
                    .text_color(if enabled {
                        theme.foreground
                    } else {
                        theme.gutter_foreground
                    })
                    .truncate()
                    .child(label),
            )
            .when(has_chevron, |el| {
                el.child(icon_svg(ICON_CHEVRON_RIGHT, 11.0, theme.gutter_foreground))
            })
    };

    let main_menu = div()
        .id(("folder-menu", tab_id))
        .w(px(200.0))
        .rounded(px(8.0))
        .bg(theme.header_background)
        .border_1()
        .border_color(theme.header_border)
        .shadow_lg()
        .occlude()
        .p(px(4.0))
        .flex()
        .flex_col()
        .gap(px(1.0))
        .child(menu_item(
            ("fm-choose", tab_id),
            "Choose Folder...".to_owned(),
            FolderMenuAction::ChooseFolder,
            false,
            true,
        ))
        .child(menu_item(
            ("fm-reveal", tab_id),
            if cfg!(target_os = "macos") {
                "Reveal in Finder"
            } else if cfg!(target_os = "windows") {
                "Reveal in Explorer"
            } else {
                "Open Folder"
            }
            .to_owned(),
            FolderMenuAction::RevealInFinder,
            false,
            true,
        ))
        .child(menu_item(
            ("fm-copy", tab_id),
            "Copy Path".to_owned(),
            FolderMenuAction::CopyPath,
            false,
            true,
        ))
        .child(
            div()
                .w_full()
                .h(px(1.0))
                .my(px(3.0))
                .bg(theme.header_border),
        )
        .child(menu_item(
            ("fm-parent", tab_id),
            "Go to Parent (..)".to_owned(),
            FolderMenuAction::GoToParent,
            false,
            has_parent,
        ))
        .child(menu_item(
            ("fm-home", tab_id),
            "Go to Home (~)".to_owned(),
            FolderMenuAction::GoToHome,
            false,
            true,
        ))
        .child(
            div()
                .w_full()
                .h(px(1.0))
                .my(px(3.0))
                .bg(theme.header_border),
        )
        .child(menu_item(
            ("fm-enclosing", tab_id),
            "Enclosing Folders".to_owned(),
            FolderMenuAction::OpenSubmenu(Some(FolderSubmenu::Enclosing)),
            true,
            !state.cached_enclosing.is_empty(),
        ))
        .child(menu_item(
            ("fm-subfolders", tab_id),
            format!("Subfolders ({subfolders_count})"),
            FolderMenuAction::OpenSubmenu(Some(FolderSubmenu::Subfolders)),
            true,
            subfolders_count > 0,
        ));

    let submenu_el = active_sub.map(|sub| {
        let paths: &[PathBuf] = match sub {
            FolderSubmenu::Enclosing => &state.cached_enclosing,
            FolderSubmenu::Subfolders => &state.cached_subfolders,
        };
        let mut sub_box = div()
            .id(("folder-submenu", tab_id))
            .w(px(200.0))
            .max_h(px(260.0))
            .overflow_y_scroll()
            .rounded(px(8.0))
            .bg(theme.header_background)
            .border_1()
            .border_color(theme.header_border)
            .shadow_lg()
            .occlude()
            .p(px(4.0))
            .flex()
            .flex_col()
            .gap(px(1.0));

        for (idx, path) in paths.iter().enumerate() {
            let name = folder_display_name(path);
            let p = path.clone();
            sub_box = sub_box.child(
                div()
                    .id(("fm-sub-item", (tab_id << 16) ^ (idx as u64)))
                    .w_full()
                    .px(px(8.0))
                    .py(px(5.0))
                    .rounded(px(5.0))
                    .hover(|s| s.bg(theme.foreground.alpha(0.09)))
                    .cursor(CursorStyle::PointingHand)
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            on_folder_action(
                                this,
                                FolderMenuAction::SelectFolder(p.clone()),
                                window,
                                cx,
                            );
                        }),
                    )
                    .child(icon_svg(ICON_FOLDER, 12.0, theme.foreground.alpha(0.75)))
                    .child(
                        div()
                            .text_size(aera_ui::rem_px(11.5))
                            .text_color(theme.foreground)
                            .truncate()
                            .child(name),
                    ),
            );
        }
        sub_box
    });

    div()
        .absolute()
        .bottom(px(44.0))
        .right(px(10.0))
        .flex()
        .items_end()
        .gap(px(6.0))
        .when_some(submenu_el, gpui::ParentElement::child)
        .child(main_menu)
}
