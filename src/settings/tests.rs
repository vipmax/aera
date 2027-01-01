use super::*;

#[test]
fn defaults_and_clamping_handle_invalid_inputs() {
    let bad = AppSettings {
        theme_id: "nonexistent".to_string(),
        ui_zoom: f32::NAN,
        ui_font_size: f32::NAN,
        ui_font_weight: FontWeightSetting::Medium,
        ui_icon_size: f32::NAN,
        editor_font_size: f32::NAN,
        editor_line_height: 2.0,
        editor_font_weight: FontWeightSetting::Light,
        terminal_font_size: 999.0,
        terminal_font_weight: FontWeightSetting::Semibold,
        terminal_default_mode: TerminalModeSetting::Interactive,
        terminal_shell: "  /bin/zsh  ".to_string(),
        history_show_graph: false,
        agent_chat_font_size: f32::INFINITY,
        agent_chat_font_weight: FontWeightSetting::Medium,
        agent_chat_text_width: Some(120.0),
        agent_chat_tool_width: Some(f32::NAN),
        agent_chat_smooth_scroll: false,
        agent_system_prompt: "  Be concise.\nUse Rust.  ".to_string(),
        agent_system_prompt_mode: AgentSystemPromptMode::Override,
        agent_roles: Vec::new(),
        agent_dock_bounce: DockBounceMode::Continuous,
        projects_indicator_style: ProjectsIndicatorStyle::Avatar,
        projects_aura_style: AuraStyle::Swirl,
        projects_aura_transition: AuraTransition::Shockwave,
        projects_aura_fps: AuraFps::Fps30,
        projects_idle_indicator: ProjectsIdleIndicator::MutedDot,
        projects_avatar_size: 999.0,
        projects_avatar_position: ProjectsAvatarPosition::Right,
        projects_folder_icon: ProjectsFolderIconStyle::Chevron,
        projects_folder_icon_position: ProjectsAvatarPosition::Right,
        projects_show_project_path: false,
        projects_show_project_count: false,
        projects_row_lines: ProjectsRowLines::One,
        projects_row_padding: 99.0,
        projects_row_gap: -5.0,
        projects_font_size: 99.0,
        projects_show_status_text: false,
        projects_show_working_label: false,
        projects_show_time: false,
        projects_show_turn_diff: true,
        projects_sort_active_first: true,
        restore_last_project: false,
        remember_window_bounds: true,
    }
    .clamped();

    assert_eq!(bad.theme_id, DEFAULT_THEME_ID);
    assert_eq!(bad.ui_zoom, DEFAULT_UI_ZOOM);
    assert_eq!(bad.editor_font_size, DEFAULT_FONT_SIZE);
    assert_eq!(bad.editor_line_height, MIN_LINE_HEIGHT);
    assert_eq!(bad.terminal_font_size, MAX_FONT_SIZE);
    assert_eq!(bad.terminal_shell, "/bin/zsh");
    assert_eq!(
        bad.agent_chat_text_width,
        Some(aera_agent_chat::MIN_CHAT_CONTENT_WIDTH)
    );
    assert_eq!(bad.agent_chat_tool_width, None);
    assert_eq!(bad.agent_system_prompt, "Be concise.\nUse Rust.");
    assert_eq!(
        bad.agent_system_prompt_config(),
        Some(AgentSystemPromptConfig {
            text: "Be concise.\nUse Rust.".to_string(),
            mode: AgentSystemPromptMode::Override,
        })
    );
    assert_eq!(bad.agent_dock_bounce, DockBounceMode::Continuous);
    assert_eq!(bad.projects_avatar_size, MAX_PROJECTS_AVATAR_SIZE);
    assert_eq!(bad.projects_row_padding, MAX_PROJECTS_ROW_PADDING);
    assert_eq!(bad.projects_row_gap, MIN_PROJECTS_ROW_GAP);
    assert_eq!(bad.projects_font_size, MAX_PROJECTS_FONT_SIZE);

    let non_finite_projects = AppSettings {
        projects_avatar_size: f32::NAN,
        projects_row_padding: -0.0,
        projects_row_gap: -0.0,
        projects_font_size: f32::INFINITY,
        ..AppSettings::default()
    }
    .clamped();
    assert_eq!(
        non_finite_projects.projects_avatar_size,
        AppSettings::default().projects_avatar_size
    );
    assert_eq!(
        non_finite_projects.projects_avatar_size,
        DEFAULT_PROJECTS_AVATAR_SIZE
    );
    assert!(!non_finite_projects.projects_row_padding.is_sign_negative());
    assert!(!non_finite_projects.projects_row_gap.is_sign_negative());
    assert_eq!(
        non_finite_projects.projects_font_size,
        DEFAULT_PROJECTS_FONT_SIZE
    );
}

#[test]
fn partial_json_deserializes_with_defaults() {
    let parsed: AppSettings = serde_json::from_str::<AppSettings>(r#"{"theme_id":"dracula"}"#)
        .expect("partial JSON parses")
        .clamped();
    assert_eq!(parsed.theme_id, "dracula");
    assert_eq!(parsed.editor_font_size, DEFAULT_FONT_SIZE);
    assert_eq!(parsed.agent_system_prompt, "");
    assert_eq!(
        parsed.agent_system_prompt_mode,
        AgentSystemPromptMode::Append
    );
    assert_eq!(parsed.agent_system_prompt_config(), None);
    assert!(parsed.agent_chat_smooth_scroll);
    assert_eq!(parsed.agent_dock_bounce, DockBounceMode::Once);
    assert!(parsed.restore_last_project);
    let defaults = AppSettings::default();
    assert_eq!(
        parsed.projects_indicator_style,
        defaults.projects_indicator_style
    );
    assert_eq!(parsed.projects_avatar_size, defaults.projects_avatar_size);
    assert_eq!(parsed.projects_aura_fps, defaults.projects_aura_fps);
}

#[test]
fn saves_and_loads_from_sqlite() {
    let dir = std::env::temp_dir().join(format!("aera-settings-test-{}", std::process::id()));
    let path = dir.join("aera.db");
    let _ = std::fs::remove_dir_all(&dir);

    let settings = AppSettings {
        theme_id: "catppuccin-latte".to_string(),
        ui_zoom: 1.2,
        ui_font_size: 13.0,
        ui_font_weight: FontWeightSetting::Medium,
        ui_icon_size: 16.0,
        editor_font_size: 14.0,
        editor_line_height: 22.0,
        editor_font_weight: FontWeightSetting::Light,
        terminal_font_size: 13.0,
        terminal_font_weight: FontWeightSetting::Semibold,
        terminal_default_mode: TerminalModeSetting::Interactive,
        terminal_shell: "/bin/bash".to_string(),
        history_show_graph: false,
        agent_chat_font_size: 15.0,
        agent_chat_font_weight: FontWeightSetting::Medium,
        agent_chat_text_width: Some(680.0),
        agent_chat_tool_width: Some(960.0),
        agent_chat_smooth_scroll: false,
        agent_system_prompt: "Always write unit tests.".to_string(),
        agent_system_prompt_mode: AgentSystemPromptMode::Override,
        agent_roles: Vec::new(),
        agent_dock_bounce: DockBounceMode::Off,
        projects_indicator_style: ProjectsIndicatorStyle::Avatar,
        projects_aura_style: AuraStyle::Nebula,
        projects_aura_transition: AuraTransition::Pop,
        projects_aura_fps: AuraFps::Fps60,
        projects_idle_indicator: ProjectsIdleIndicator::GreenDot,
        projects_avatar_size: 28.0,
        projects_avatar_position: ProjectsAvatarPosition::Right,
        projects_folder_icon: ProjectsFolderIconStyle::Hidden,
        projects_folder_icon_position: ProjectsAvatarPosition::Right,
        projects_show_project_path: false,
        projects_show_project_count: false,
        projects_row_lines: ProjectsRowLines::Three,
        projects_row_padding: 6.0,
        projects_row_gap: 4.0,
        projects_font_size: 14.0,
        projects_show_status_text: false,
        projects_show_working_label: false,
        projects_show_time: false,
        projects_show_turn_diff: true,
        projects_sort_active_first: true,
        restore_last_project: false,
        remember_window_bounds: false,
    };
    settings.save_to(&path).expect("save settings");
    let loaded = AppSettings::load_from(&path);
    assert_eq!(loaded, settings);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn search_filters_by_keywords_and_theme_names() {
    assert_eq!(filter_settings("").len(), SETTINGS_CATALOG.len());
    assert_eq!(filter_settings("   ").len(), SETTINGS_CATALOG.len());

    let dracula = filter_settings("dracula");
    assert_eq!(dracula.len(), 1);
    assert_eq!(dracula[0].id, SettingId::Theme);

    let font = filter_settings("font size");
    assert!(font.iter().any(|s| s.id == SettingId::EditorFontSize));
    assert!(font.iter().any(|s| s.id == SettingId::TerminalFontSize));
    assert!(!font.iter().any(|s| s.id == SettingId::HistoryShowGraph));

    let shell = filter_settings("zsh");
    assert_eq!(shell.len(), 1);
    assert_eq!(shell[0].id, SettingId::TerminalShell);

    let sys_prompt = filter_settings("system prompt");
    assert!(
        sys_prompt
            .iter()
            .any(|s| s.id == SettingId::AgentSystemPrompt)
    );
    assert!(sys_prompt.iter().any(|s| s.id == SettingId::AgentRoles));

    let dock_bounce = filter_settings("dock bounce");
    assert_eq!(dock_bounce.len(), 1);
    assert_eq!(dock_bounce[0].id, SettingId::AgentDockBounce);

    assert!(filter_settings("zzzz_no_such_setting_xyz").is_empty());
}

#[test]
fn theme_filter_narrows_when_specific_and_falls_back_when_general() {
    let latte = filter_themes("latte");
    assert!(!latte.is_empty());
    assert!(latte.iter().all(|t| t.id.contains("latte")));

    let light = filter_themes("light");
    assert!(!light.is_empty());
    assert!(light.iter().all(|t| !t.is_dark));

    let general = filter_themes("palette");
    assert_eq!(general.len(), Theme::ALL.len());
}

#[test]
fn yaml_round_trip_preserves_all_settings() {
    let original = AppSettings {
        theme_id: "tokyo-night".to_string(),
        ui_zoom: 1.3,
        ui_font_size: 14.0,
        ui_font_weight: FontWeightSetting::Medium,
        ui_icon_size: 18.0,
        editor_font_size: 15.0,
        editor_line_height: 23.0,
        editor_font_weight: FontWeightSetting::Semibold,
        terminal_font_size: 14.0,
        terminal_font_weight: FontWeightSetting::Light,
        terminal_default_mode: TerminalModeSetting::Interactive,
        terminal_shell: "/opt/homebrew/bin/fish".to_string(),
        history_show_graph: false,
        agent_chat_font_size: 15.5,
        agent_chat_font_weight: FontWeightSetting::Medium,
        agent_chat_text_width: Some(740.0),
        agent_chat_tool_width: None,
        agent_chat_smooth_scroll: false,
        agent_system_prompt: "Line 1\nLine 2".to_string(),
        agent_system_prompt_mode: AgentSystemPromptMode::Override,
        agent_roles: aera_agent_chat::default_agent_roles(),
        agent_dock_bounce: DockBounceMode::Continuous,
        projects_indicator_style: ProjectsIndicatorStyle::Avatar,
        projects_aura_style: AuraStyle::Swirl,
        projects_aura_transition: AuraTransition::Shockwave,
        projects_aura_fps: AuraFps::Fps30,
        projects_idle_indicator: ProjectsIdleIndicator::MutedDot,
        projects_avatar_size: 30.0,
        projects_avatar_position: ProjectsAvatarPosition::Right,
        projects_folder_icon: ProjectsFolderIconStyle::Chevron,
        projects_folder_icon_position: ProjectsAvatarPosition::Right,
        projects_show_project_path: false,
        projects_show_project_count: false,
        projects_row_lines: ProjectsRowLines::One,
        projects_row_padding: 3.0,
        projects_row_gap: 5.0,
        projects_font_size: 11.0,
        projects_show_status_text: false,
        projects_show_working_label: false,
        projects_show_time: false,
        projects_show_turn_diff: true,
        projects_sort_active_first: true,
        restore_last_project: false,
        remember_window_bounds: true,
    };
    let yaml = original.to_yaml(Some(36.0));
    let parsed = AppSettings::from_yaml(&yaml).expect("valid exported YAML");
    assert_eq!(parsed.settings, original);
    assert_eq!(parsed.agent_avatar_size, Some(36.0));

    let off_yaml = AppSettings {
        agent_dock_bounce: DockBounceMode::Off,
        ..original
    }
    .to_yaml(None);
    let parsed_off = AppSettings::from_yaml(&off_yaml).expect("valid exported YAML with off");
    assert_eq!(parsed_off.settings.agent_dock_bounce, DockBounceMode::Off);
}

#[test]
fn yaml_import_supports_comments_quotes_partial_fields_and_unknown_keys() {
    let yaml = r#"---
# User edited config
theme_id: "dracula" # comment after quoted value
editor_font_size: 14
terminal_default_mode: blocks
terminal_shell: '/bin/zsh'
history_show_graph: no
future_nested:
  ignored_child: 123
...
"#;
    let parsed = AppSettings::from_yaml(yaml).expect("parse hand-edited YAML");
    assert_eq!(parsed.settings.theme_id, "dracula");
    assert_eq!(parsed.settings.editor_font_size, 14.0);
    assert_eq!(
        parsed.settings.terminal_default_mode,
        TerminalModeSetting::MultiBuffer
    );
    assert_eq!(parsed.settings.terminal_shell, "/bin/zsh");
    assert!(!parsed.settings.history_show_graph);
    assert!(parsed.settings.restore_last_project);
    assert_eq!(parsed.agent_avatar_size, None);
}

#[test]
fn yaml_import_rejects_invalid_syntax_unknown_theme_and_empty_input() {
    assert!(AppSettings::from_yaml("").is_err());
    assert!(AppSettings::from_yaml("# just a comment\n").is_err());
    assert!(AppSettings::from_yaml("not_a_mapping").is_err());
    assert!(AppSettings::from_yaml("theme_id: unknown-palette\n").is_err());
    assert!(AppSettings::from_yaml("editor_font_size: abc\n").is_err());
    assert!(AppSettings::from_yaml("history_show_graph: maybe\n").is_err());
    assert!(AppSettings::from_yaml("terminal_default_mode: weird\n").is_err());
    assert!(AppSettings::from_yaml("agent_system_prompt_mode: replace\n").is_err());
    assert!(AppSettings::from_yaml("agent_dock_bounce: turbo\n").is_err());
}

#[test]
fn yaml_import_parses_agent_dock_bounce_modes_and_aliases() {
    for (raw, expected) in [
        ("agent_dock_bounce: off\n", DockBounceMode::Off),
        ("agent_dock_bounce: \"off\"\n", DockBounceMode::Off),
        ("agent_dock_bounce: false\n", DockBounceMode::Off),
        ("agent_dock_bounce: disabled\n", DockBounceMode::Off),
        ("agent_dock_bounce: once\n", DockBounceMode::Once),
        ("agent_dock_bounce: true\n", DockBounceMode::Once),
        ("agent_dock_bounce: informational\n", DockBounceMode::Once),
        (
            "agent_dock_bounce: continuous\n",
            DockBounceMode::Continuous,
        ),
        ("agent_dock_bounce: critical\n", DockBounceMode::Continuous),
    ] {
        let parsed = AppSettings::from_yaml(raw).unwrap_or_else(|e| panic!("{raw}: {e}"));
        assert_eq!(parsed.settings.agent_dock_bounce, expected, "{raw}");
    }
}

#[test]
fn settings_search_finds_projects_panel_aura_and_spinner_options() {
    let aura_hits = filter_settings("aura");
    assert!(
        aura_hits
            .iter()
            .any(|d| d.id == SettingId::ProjectsIndicatorStyle)
    );
    let spinner_hits = filter_settings("spinner");
    assert!(
        spinner_hits
            .iter()
            .any(|d| d.id == SettingId::ProjectsIndicatorStyle)
    );
    let sort_hits = filter_settings("active");
    assert!(
        sort_hits
            .iter()
            .any(|d| d.id == SettingId::ProjectsSortActiveFirst)
    );
    let row_hits = filter_settings("rows");
    assert!(row_hits.iter().any(|d| d.id == SettingId::ProjectsRowLines));

    for (raw, expected) in [
        ("projects_row_lines: 1\n", ProjectsRowLines::One),
        ("projects_row_lines: one\n", ProjectsRowLines::One),
        ("projects_row_lines: single\n", ProjectsRowLines::One),
        ("projects_row_lines: 2\n", ProjectsRowLines::Two),
        ("projects_row_lines: two\n", ProjectsRowLines::Two),
        ("projects_row_lines: 3\n", ProjectsRowLines::Three),
        ("projects_row_lines: three\n", ProjectsRowLines::Three),
    ] {
        let parsed = AppSettings::from_yaml(raw).unwrap_or_else(|e| panic!("{raw}: {e}"));
        assert_eq!(parsed.settings.projects_row_lines, expected, "{raw}");
    }
    assert!(AppSettings::from_yaml("projects_row_lines: 4\n").is_err());

    let preset_hits = filter_settings("preset");
    assert!(
        preset_hits
            .iter()
            .any(|d| d.id == SettingId::ProjectsPreset)
    );
    let mut s = AppSettings::default();
    assert_eq!(
        ProjectsPanelPreset::matching(&s),
        Some(ProjectsPanelPreset::Minimal)
    );
    // Dirty every customizable setting to prove presets overwrite all of them.
    s.projects_avatar_size = 64.0;
    s.projects_avatar_position = ProjectsAvatarPosition::Right;
    s.projects_folder_icon = ProjectsFolderIconStyle::Hidden;
    s.projects_folder_icon_position = ProjectsAvatarPosition::Right;
    s.projects_show_project_path = true;
    s.projects_show_project_count = true;
    s.projects_row_padding = 12.0;
    s.projects_row_gap = 9.0;
    s.projects_font_size = 15.0;
    s.projects_show_working_label = true;
    s.projects_show_time = false;
    s.projects_show_turn_diff = true;
    assert_eq!(ProjectsPanelPreset::matching(&s), None);

    ProjectsPanelPreset::Minimal.apply(&mut s);
    assert_eq!(
        ProjectsPanelPreset::matching(&s),
        Some(ProjectsPanelPreset::Minimal)
    );
    assert_eq!(s.projects_indicator_style, ProjectsIndicatorStyle::Aura);
    assert_eq!(s.projects_aura_style, AuraStyle::Pulse);
    assert_eq!(s.projects_aura_transition, AuraTransition::Fade);
    assert_eq!(s.projects_aura_fps, AuraFps::Fps15);
    assert_eq!(s.projects_avatar_size, 26.0);
    assert_eq!(s.projects_avatar_position, ProjectsAvatarPosition::Left);
    assert_eq!(s.projects_folder_icon, ProjectsFolderIconStyle::Chevron);
    assert_eq!(
        s.projects_folder_icon_position,
        ProjectsAvatarPosition::Left
    );
    assert!(!s.projects_show_project_path);
    assert!(!s.projects_show_project_count);
    assert_eq!(s.projects_idle_indicator, ProjectsIdleIndicator::Hidden);
    assert_eq!(s.projects_row_lines, ProjectsRowLines::One);
    assert_eq!(s.projects_row_padding, 4.0);
    assert_eq!(s.projects_row_gap, 2.0);
    assert_eq!(s.projects_font_size, 12.0);
    assert!(!s.projects_show_status_text);
    assert!(!s.projects_show_working_label);
    assert!(s.projects_show_time);
    assert!(!s.projects_show_turn_diff);
    assert!(!s.projects_sort_active_first);

    ProjectsPanelPreset::Pro.apply(&mut s);
    assert_eq!(
        ProjectsPanelPreset::matching(&s),
        Some(ProjectsPanelPreset::Pro)
    );
    assert_eq!(s.projects_indicator_style, ProjectsIndicatorStyle::Avatar);
    assert_eq!(s.projects_avatar_size, 26.0);
    assert_eq!(s.projects_idle_indicator, ProjectsIdleIndicator::MutedDot);
    assert_eq!(s.projects_row_lines, ProjectsRowLines::Three);
    assert_eq!(s.projects_row_padding, 6.0);
    assert_eq!(s.projects_row_gap, 3.0);
    assert_eq!(s.projects_font_size, 13.0);
    assert!(s.projects_show_status_text);
    assert!(s.projects_show_working_label);
    assert!(s.projects_show_turn_diff);
    assert!(s.projects_sort_active_first);

    ProjectsPanelPreset::Default.apply(&mut s);
    assert_eq!(
        ProjectsPanelPreset::matching(&s),
        Some(ProjectsPanelPreset::Default)
    );
    s.projects_row_gap = 7.0;
    assert_eq!(ProjectsPanelPreset::matching(&s), None);

    let avatar_size_hits = filter_settings("avatar");
    assert!(
        avatar_size_hits
            .iter()
            .any(|d| d.id == SettingId::ProjectsAvatarSize)
    );
    let parsed_size = AppSettings::from_yaml("projects_avatar_size: 32\n").expect("valid size");
    assert_eq!(parsed_size.settings.projects_avatar_size, 32.0);
    assert!(AppSettings::from_yaml("projects_avatar_size: .nan\n").is_err());
    let parsed_pos =
        AppSettings::from_yaml("projects_avatar_position: right\n").expect("valid pos");
    assert_eq!(
        parsed_pos.settings.projects_avatar_position,
        ProjectsAvatarPosition::Right
    );
    let pos_hits = filter_settings("position");
    assert!(
        pos_hits
            .iter()
            .any(|d| d.id == SettingId::ProjectsAvatarPosition)
    );
    let time_hits = filter_settings("timestamp");
    assert!(
        time_hits
            .iter()
            .any(|d| d.id == SettingId::ProjectsShowTime)
    );
    let parsed_time = AppSettings::from_yaml("projects_show_time: false\n").expect("valid time");
    assert!(!parsed_time.settings.projects_show_time);
    let parsed_folder =
        AppSettings::from_yaml("projects_folder_icon: chevron\n").expect("valid folder icon");
    assert_eq!(
        parsed_folder.settings.projects_folder_icon,
        ProjectsFolderIconStyle::Chevron
    );
    let chevron_hits = filter_settings("chevron");
    assert!(
        chevron_hits
            .iter()
            .any(|d| d.id == SettingId::ProjectsFolderIconStyle)
    );
    let parsed_path =
        AppSettings::from_yaml("projects_show_project_path: false\n").expect("valid path toggle");
    assert!(!parsed_path.settings.projects_show_project_path);
    let parsed_count =
        AppSettings::from_yaml("projects_show_project_count: false\n").expect("valid count toggle");
    assert!(!parsed_count.settings.projects_show_project_count);
    let parsed_folder_pos =
        AppSettings::from_yaml("projects_folder_icon_position: right\n").expect("valid folder pos");
    assert_eq!(
        parsed_folder_pos.settings.projects_folder_icon_position,
        ProjectsAvatarPosition::Right
    );
    let parsed_diff =
        AppSettings::from_yaml("projects_show_turn_diff: true\n").expect("valid turn diff");
    assert!(parsed_diff.settings.projects_show_turn_diff);
    let parsed_spacing = AppSettings::from_yaml("projects_row_padding: 7\nprojects_row_gap: 5\n")
        .expect("valid spacing");
    assert_eq!(parsed_spacing.settings.projects_row_padding, 7.0);
    assert_eq!(parsed_spacing.settings.projects_row_gap, 5.0);
    assert!(AppSettings::from_yaml("projects_row_padding: .nan\n").is_err());
    assert!(AppSettings::from_yaml("projects_row_gap: .inf\n").is_err());
    let parsed_font = AppSettings::from_yaml("projects_font_size: 14\n").expect("valid font size");
    assert_eq!(parsed_font.settings.projects_font_size, 14.0);
    assert!(AppSettings::from_yaml("projects_font_size: .nan\n").is_err());
    let parsed_aura =
        AppSettings::from_yaml("projects_aura_style: swirl\nprojects_aura_transition: ring\n")
            .expect("valid aura options");
    assert_eq!(parsed_aura.settings.projects_aura_style, AuraStyle::Swirl);
    assert_eq!(
        parsed_aura.settings.projects_aura_transition,
        AuraTransition::Shockwave
    );
    let parsed_fps = AppSettings::from_yaml("projects_aura_fps: 60\n").expect("valid aura fps");
    assert_eq!(parsed_fps.settings.projects_aura_fps, AuraFps::Fps60);
    let parsed_fps_15 =
        AppSettings::from_yaml("projects_aura_fps: 15\n").expect("valid aura fps 15");
    assert_eq!(parsed_fps_15.settings.projects_aura_fps, AuraFps::Fps15);
}

#[test]
fn yaml_import_parses_agent_system_prompt_and_mode() {
    let yaml = "agent_system_prompt: \"  Follow AGENTS.md\\nKeep diffs minimal  \"\nagent_system_prompt_mode: override\n";
    let parsed = AppSettings::from_yaml(yaml).expect("parse system prompt yaml");
    assert_eq!(
        parsed.settings.agent_system_prompt,
        "Follow AGENTS.md\nKeep diffs minimal"
    );
    assert_eq!(
        parsed.settings.agent_system_prompt_mode,
        AgentSystemPromptMode::Override
    );

    let cleared =
        AppSettings::from_yaml("agent_system_prompt: null\nagent_system_prompt_mode: append\n")
            .expect("parse null system prompt");
    assert_eq!(cleared.settings.agent_system_prompt, "");
    assert_eq!(
        cleared.settings.agent_system_prompt_mode,
        AgentSystemPromptMode::Append
    );
}

#[test]
fn yaml_import_supports_flow_mapping_nulls_and_rejects_non_finite() {
    let flow = "{theme_id: dracula, editor_font_size: 16, terminal_shell: null, agent_avatar_size: null, extra: [1, {a: b}]}";
    let parsed = AppSettings::from_yaml(flow).expect("parse YAML 1.2 flow mapping");
    assert_eq!(parsed.settings.theme_id, "dracula");
    assert_eq!(parsed.settings.editor_font_size, 16.0);
    assert_eq!(parsed.settings.terminal_shell, "");
    assert_eq!(parsed.agent_avatar_size, None);

    assert!(AppSettings::from_yaml("editor_font_size: .nan\n").is_err());
    assert!(AppSettings::from_yaml("editor_font_size: .inf\n").is_err());
    assert!(AppSettings::from_yaml("theme_id: null\n").is_err());
}

#[test]
fn search_finds_yaml_export_import_setting() {
    let by_yaml = filter_settings("yaml");
    assert!(by_yaml.iter().any(|s| s.id == SettingId::YamlConfig));
    let by_export = filter_settings("export");
    assert!(by_export.iter().any(|s| s.id == SettingId::YamlConfig));
    let by_import = filter_settings("import");
    assert!(by_import.iter().any(|s| s.id == SettingId::YamlConfig));
}

#[test]
fn yaml_import_parses_chat_widths_as_full_null_or_clamped_px() {
    let yaml = "agent_chat_text_width: full\nagent_chat_tool_width: 2400\n";
    let parsed = AppSettings::from_yaml(yaml).expect("parse chat widths");
    assert_eq!(parsed.settings.agent_chat_text_width, None);
    assert_eq!(
        parsed.settings.agent_chat_tool_width,
        Some(aera_agent_chat::MAX_CHAT_CONTENT_WIDTH)
    );

    let yaml_null = "agent_chat_text_width: null
agent_chat_tool_width: 880
";
    let parsed_null = AppSettings::from_yaml(yaml_null).expect("parse null width");
    assert_eq!(parsed_null.settings.agent_chat_text_width, None);
    assert_eq!(parsed_null.settings.agent_chat_tool_width, Some(880.0));

    assert!(
        AppSettings::from_yaml(
            "agent_chat_text_width: wide
"
        )
        .is_err()
    );
}

#[test]
fn search_finds_chat_width_settings() {
    let by_width = filter_settings("width");
    assert!(
        by_width
            .iter()
            .any(|s| s.id == SettingId::AgentChatTextWidth)
    );
    assert!(
        by_width
            .iter()
            .any(|s| s.id == SettingId::AgentChatToolWidth)
    );

    let by_tool = filter_settings("tool call width");
    assert!(
        by_tool
            .iter()
            .any(|s| s.id == SettingId::AgentChatToolWidth)
    );
}

#[test]
fn search_and_yaml_support_agent_chat_smooth_scroll() {
    for query in [
        "smooth",
        "120 fps",
        "agent chat smooth 120 fps scroll",
        "trackpad",
    ] {
        let matches = filter_settings(query);
        assert!(
            matches
                .iter()
                .any(|s| s.id == SettingId::AgentChatSmoothScroll),
            "expected query `{query}` to match SettingId::AgentChatSmoothScroll"
        );
    }

    let parsed = AppSettings::from_yaml("agent_chat_smooth_scroll: false\n")
        .expect("parse smooth scroll yaml");
    assert!(!parsed.settings.agent_chat_smooth_scroll);
    assert!(AppSettings::from_yaml("agent_chat_smooth_scroll: maybe\n").is_err());
}

#[test]
fn chat_theme_from_builds_valid_themes_for_all_palettes() {
    for theme in Theme::ALL {
        let mb = Arc::new(multibuffer_theme_from(
            theme,
            DEFAULT_FONT_SIZE,
            DEFAULT_LINE_HEIGHT,
            DEFAULT_UI_ZOOM,
            FontWeightSetting::Normal,
        ));
        let chat = chat_theme_from(
            theme,
            mb.clone(),
            DEFAULT_UI_ZOOM,
            DEFAULT_CHAT_FONT_SIZE,
            FontWeightSetting::Normal,
            1.0,
        );
        assert_eq!(chat.is_dark, theme.is_dark, "{}", theme.id);
        assert_ne!(chat.bg, chat.fg, "{}", theme.id);
        assert_ne!(chat.accent, chat.accent_fg, "{}", theme.id);
        assert!(chat.scrollbar.a > 0.1, "{}", theme.id);
        assert_eq!(chat.syntax.bg_editor, mb.bg_editor, "{}", theme.id);
        assert!(
            chat.purple.s > 0.15,
            "tool pill color should be saturated for {}",
            theme.id
        );
        if theme.id == "vesper" {
            assert_ne!(chat.info, chat.accent);
        }
    }
}

#[test]
fn search_finds_app_updates_setting() {
    for query in [
        "update", "updates", "install", "upgrade", "check", "restart",
    ] {
        let matches = filter_settings(query);
        assert!(
            matches.iter().any(|s| s.id == SettingId::AppUpdates),
            "expected query `{query}` to match SettingId::AppUpdates"
        );
    }
}

#[test]
fn markdown_preview_theme_from_builds_valid_themes_for_all_palettes() {
    for theme in Theme::ALL {
        let md = markdown_preview_theme_from(theme, DEFAULT_FONT_SIZE, DEFAULT_UI_ZOOM);
        assert_eq!(md.is_dark, theme.is_dark, "{}", theme.id);
        assert_ne!(md.bg, md.fg, "{}", theme.id);
        assert!(md.font_size >= md.code_font_size, "{}", theme.id);
        assert!(md.scrollbar.a > 0.1, "{}", theme.id);
    }
}

#[test]
fn agent_roles_roundtrip_yaml_json_and_search() {
    for query in ["role", "roles", "reviewer", "valgrind", "profiler"] {
        assert!(
            filter_settings(query)
                .iter()
                .any(|s| s.id == SettingId::AgentRoles),
            "expected query `{query}` to match SettingId::AgentRoles"
        );
    }

    // Legacy JSON without `agent_roles` populates the 4 default roles.
    let legacy = AppSettings::from_json_str(Some(r#"{"theme_id":"vesper"}"#));
    assert_eq!(legacy.agent_roles.len(), 4);

    // Explicit empty `agent_roles: []` stays empty instead of resurrecting defaults.
    let empty = AppSettings::from_json_str(Some(r#"{"agent_roles":[]}"#));
    assert_eq!(empty.agent_roles, Vec::new());

    let custom = AppSettings {
        agent_roles: vec![aera_agent_chat::AgentRole {
            id: "boss".to_string(),
            name: "Strict Reviewer".to_string(),
            description: "Checks CPU and mem".to_string(),
            system_prompt: "Audit every allocation".to_string(),
            mode: aera_agent_chat::AgentSystemPromptMode::Override,
        }],
        ..AppSettings::default()
    };
    let yaml = custom.to_yaml(None);
    let parsed = AppSettings::from_yaml(&yaml).expect("parse exported roles yaml");
    assert_eq!(parsed.settings.agent_roles, custom.agent_roles);
}

#[test]
fn ui_zoom_clamps_rounds_scales_themes_and_roundtrips_yaml() {
    let low = AppSettings {
        ui_zoom: 0.1,
        ..AppSettings::default()
    }
    .clamped();
    assert!((low.ui_zoom - MIN_UI_ZOOM).abs() < 1e-6);

    let high = AppSettings {
        ui_zoom: 5.0,
        ..AppSettings::default()
    }
    .clamped();
    assert!((high.ui_zoom - MAX_UI_ZOOM).abs() < 1e-6);

    let rounded = AppSettings {
        ui_zoom: 1.200_000_5,
        ..AppSettings::default()
    }
    .clamped();
    assert!((rounded.ui_zoom - 1.2).abs() < 1e-6);

    let theme = Theme::default_theme();
    let editor_100 = multibuffer_theme_from(theme, 12.0, 19.0, 1.0, FontWeightSetting::Normal);
    let editor_150 = multibuffer_theme_from(theme, 12.0, 19.0, 1.5, FontWeightSetting::Medium);
    assert!((editor_150.font_size - editor_100.font_size * 1.5).abs() < 1e-4);
    assert!(editor_150.line_height > editor_100.line_height);
    assert!(editor_150.gutter_font_size > editor_100.gutter_font_size);
    assert_eq!(editor_150.font_weight, gpui::FontWeight::MEDIUM);

    let preview_100 = markdown_preview_theme_from(theme, 12.0, 1.0);
    let preview_150 = markdown_preview_theme_from(theme, 12.0, 1.5);
    assert!((preview_150.font_size - preview_100.font_size * 1.5).abs() < 1e-4);
    assert!((preview_150.code_font_size - preview_100.code_font_size * 1.5).abs() < 1e-4);

    let chat_150 = chat_theme_from(
        theme,
        Arc::new(editor_150),
        1.5,
        15.0,
        FontWeightSetting::Semibold,
        1.5,
    );
    assert!((chat_150.ui_zoom - 1.5).abs() < 1e-6);
    assert!((chat_150.font_size - 15.0).abs() < 1e-6);
    assert_eq!(chat_150.font_weight, gpui::FontWeight::SEMIBOLD);

    assert!(
        filter_settings("zoom")
            .iter()
            .any(|s| s.id == SettingId::UiZoom)
    );
    assert!(AppSettings::from_yaml("ui_zoom: .nan\n").is_err());
    let parsed = AppSettings::from_yaml("ui_zoom: 1.4\n").expect("parse ui_zoom yaml");
    assert!((parsed.settings.ui_zoom - 1.4).abs() < 1e-6);
}

#[test]
fn font_size_and_weight_settings_clamp_roundtrip_and_scale() {
    let clamped = AppSettings {
        ui_font_size: f32::NAN,
        ui_icon_size: 999.0,
        agent_chat_font_size: 14.7,
        ui_font_weight: FontWeightSetting::Medium,
        editor_font_weight: FontWeightSetting::Light,
        terminal_font_weight: FontWeightSetting::Semibold,
        agent_chat_font_weight: FontWeightSetting::Medium,
        ..AppSettings::default()
    }
    .clamped();
    assert!((clamped.ui_font_size - DEFAULT_UI_FONT_SIZE).abs() < 1e-6);
    assert!((clamped.ui_icon_size - MAX_ICON_SIZE).abs() < 1e-6);
    assert!((clamped.agent_chat_font_size - 14.5).abs() < 1e-6);
    assert!((clamped.effective_rem_size() - aera_ui::DEFAULT_REM_SIZE).abs() < 1e-6);

    let scaled = AppSettings {
        ui_font_size: 15.0,
        ui_icon_size: 21.0,
        ui_zoom: 1.2,
        ..AppSettings::default()
    }
    .clamped();
    assert!((scaled.effective_rem_size() - (16.0 * (15.0 / 12.0) * 1.2)).abs() < 1e-4);
    assert!((scaled.effective_icon_scale() - ((21.0 / DEFAULT_ICON_SIZE) * 1.2)).abs() < 1e-4);

    let yaml = clamped.to_yaml(None);
    let parsed = AppSettings::from_yaml(&yaml).expect("roundtrip font settings yaml");
    assert_eq!(parsed.settings.ui_font_size, clamped.ui_font_size);
    assert_eq!(parsed.settings.ui_icon_size, clamped.ui_icon_size);
    assert_eq!(parsed.settings.ui_font_weight, FontWeightSetting::Medium);
    assert_eq!(parsed.settings.editor_font_weight, FontWeightSetting::Light);
    assert_eq!(
        parsed.settings.terminal_font_weight,
        FontWeightSetting::Semibold
    );
    assert_eq!(
        parsed.settings.agent_chat_font_size,
        clamped.agent_chat_font_size
    );
    assert_eq!(
        parsed.settings.agent_chat_font_weight,
        FontWeightSetting::Medium
    );

    let aliased = AppSettings::from_yaml(
        "ui_font_weight: regular\neditor_font_weight: semi_bold\nterminal_font_weight: bold\nagent_chat_font_weight: medium\nui_font_size: 14\nagent_chat_font_size: 15.5\n",
    )
    .expect("parse aliased weights");
    assert_eq!(aliased.settings.ui_font_weight, FontWeightSetting::Normal);
    assert_eq!(
        aliased.settings.editor_font_weight,
        FontWeightSetting::Semibold
    );
    assert_eq!(
        aliased.settings.terminal_font_weight,
        FontWeightSetting::Bold
    );
    assert_eq!(
        aliased.settings.agent_chat_font_weight,
        FontWeightSetting::Medium
    );
    assert!((aliased.settings.ui_font_size - 14.0).abs() < 1e-6);
    assert!((aliased.settings.agent_chat_font_size - 15.5).abs() < 1e-6);
    assert!(AppSettings::from_yaml("ui_font_size: .nan\n").is_err());
    assert!(AppSettings::from_yaml("ui_icon_size: .nan\n").is_err());
    assert!(AppSettings::from_yaml("agent_chat_font_size: .inf\n").is_err());

    let icon_matches: Vec<SettingId> = filter_settings("icon size")
        .into_iter()
        .map(|s| s.id)
        .collect();
    assert!(icon_matches.contains(&SettingId::UiIconSize));

    let weight_matches: Vec<SettingId> = filter_settings("weight")
        .into_iter()
        .map(|s| s.id)
        .collect();
    assert!(weight_matches.contains(&SettingId::UiFontWeight));
    assert!(weight_matches.contains(&SettingId::EditorFontWeight));
    assert!(weight_matches.contains(&SettingId::TerminalFontWeight));
    assert!(weight_matches.contains(&SettingId::AgentChatFontWeight));

    let size_matches: Vec<SettingId> = filter_settings("font size")
        .into_iter()
        .map(|s| s.id)
        .collect();
    assert!(size_matches.contains(&SettingId::UiFontSize));
    assert!(size_matches.contains(&SettingId::EditorFontSize));
    assert!(size_matches.contains(&SettingId::TerminalFontSize));
    assert!(size_matches.contains(&SettingId::AgentChatFontSize));
}
