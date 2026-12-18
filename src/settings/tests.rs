use super::*;

#[test]
fn defaults_and_clamping_handle_invalid_inputs() {
    let bad = AppSettings {
        theme_id: "nonexistent".to_string(),
        editor_font_size: f32::NAN,
        editor_line_height: 2.0,
        terminal_font_size: 999.0,
        terminal_default_mode: TerminalModeSetting::Interactive,
        terminal_shell: "  /bin/zsh  ".to_string(),
        history_show_graph: false,
        agent_chat_text_width: Some(120.0),
        agent_chat_tool_width: Some(f32::NAN),
        agent_chat_smooth_scroll: false,
        agent_system_prompt: "  Be concise.\nUse Rust.  ".to_string(),
        agent_system_prompt_mode: AgentSystemPromptMode::Override,
        agent_roles: Vec::new(),
        agent_dock_bounce: DockBounceMode::Continuous,
        restore_last_project: false,
        remember_window_bounds: true,
    }
    .clamped();

    assert_eq!(bad.theme_id, DEFAULT_THEME_ID);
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
}

#[test]
fn saves_and_loads_from_sqlite() {
    let dir = std::env::temp_dir().join(format!("aera-settings-test-{}", std::process::id()));
    let path = dir.join("aera.db");
    let _ = std::fs::remove_dir_all(&dir);

    let settings = AppSettings {
        theme_id: "catppuccin-latte".to_string(),
        editor_font_size: 14.0,
        editor_line_height: 22.0,
        terminal_font_size: 13.0,
        terminal_default_mode: TerminalModeSetting::Interactive,
        terminal_shell: "/bin/bash".to_string(),
        history_show_graph: false,
        agent_chat_text_width: Some(680.0),
        agent_chat_tool_width: Some(960.0),
        agent_chat_smooth_scroll: false,
        agent_system_prompt: "Always write unit tests.".to_string(),
        agent_system_prompt_mode: AgentSystemPromptMode::Override,
        agent_roles: Vec::new(),
        agent_dock_bounce: DockBounceMode::Off,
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
        editor_font_size: 15.0,
        editor_line_height: 23.0,
        terminal_font_size: 14.0,
        terminal_default_mode: TerminalModeSetting::Interactive,
        terminal_shell: "/opt/homebrew/bin/fish".to_string(),
        history_show_graph: false,
        agent_chat_text_width: Some(740.0),
        agent_chat_tool_width: None,
        agent_chat_smooth_scroll: false,
        agent_system_prompt: "Line 1\nLine 2".to_string(),
        agent_system_prompt_mode: AgentSystemPromptMode::Override,
        agent_roles: aera_agent_chat::default_agent_roles(),
        agent_dock_bounce: DockBounceMode::Continuous,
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
        ));
        let chat = chat_theme_from(theme, mb.clone());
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
        let md = markdown_preview_theme_from(theme, DEFAULT_FONT_SIZE);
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
