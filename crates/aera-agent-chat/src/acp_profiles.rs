//! Isolated agent account profiles stored under `~/aera/profiles/<profile_id>`.
//!
//! Gives each agent multiple isolated accounts (e.g. Work / Personal) with separate `GEMINI_HOME`,
//! `CLAUDE_CONFIG_DIR`, `CODEX_HOME`, or `AERA_PROFILE_DIR`.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use crate::acp_registry::default_aera_dir;

/// CLI directory flag specification for agents that require an explicit flag
/// instead of reading the profile directory from environment variables.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CliDirFlag {
    pub flag: &'static str,
    pub aliases: &'static [&'static str],
    pub binaries: &'static [&'static str],
}

impl CliDirFlag {
    /// Returns `true` if `command`'s basename matches one of the target CLI binaries.
    #[must_use]
    pub fn matches_binary(&self, command: &str) -> bool {
        let base = command
            .trim()
            .trim_matches('"')
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or("");
        !base.is_empty()
            && self
                .binaries
                .iter()
                .any(|bin| base.eq_ignore_ascii_case(bin))
    }

    /// Returns `true` if `args` already provides any flag alias (either `--flag val` or `--flag=val`).
    #[must_use]
    pub fn is_present(&self, args: &[String]) -> bool {
        args.iter().any(|arg| {
            self.aliases.iter().any(|alias| {
                arg == alias
                    || arg
                        .strip_prefix(alias)
                        .is_some_and(|rest| rest.starts_with('='))
            })
        })
    }
}

/// Declarative profile specification for a known ACP agent provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProfileSpec {
    pub root_agent_id: &'static str,
    pub aliases: &'static [&'static str],
    pub dir_env_key: &'static str,
    pub extra_env: &'static [(&'static str, &'static str)],
    pub cli_dir_flag: Option<CliDirFlag>,
}

const KNOWN_PROFILES: &[ProfileSpec] = &[
    ProfileSpec {
        root_agent_id: "antigravity-acp",
        aliases: &[
            "antigravity-acp",
            "antigravity",
            "agy",
            "gemini",
            "gemini-cli",
        ],
        dir_env_key: "GEMINI_HOME",
        extra_env: &[
            ("AGY_ACP_FORCE_FILE_STORAGE", "1"),
            ("AGY_CLI_FORCE_FILE_TOKEN_STORAGE", "1"),
        ],
        cli_dir_flag: Some(CliDirFlag {
            flag: "--gemini-dir",
            aliases: &["--gemini-dir", "--gemini_dir"],
            binaries: &[
                "antigravity",
                "antigravity.exe",
                "agy",
                "agy.exe",
                "cli_windows_x64.exe",
                "cli_windows_arm64.exe",
                "cli_darwin_arm64",
                "cli_darwin_x64",
                "cli_linux_x64",
                "cli_linux_arm64",
            ],
        }),
    },
    ProfileSpec {
        root_agent_id: "claude-code-acp",
        aliases: &["claude-code-acp", "claude-acp", "claude"],
        dir_env_key: "CLAUDE_CONFIG_DIR",
        extra_env: &[],
        cli_dir_flag: None,
    },
    ProfileSpec {
        root_agent_id: "codex-acp",
        aliases: &["codex-acp", "codex"],
        dir_env_key: "CODEX_HOME",
        extra_env: &[],
        cli_dir_flag: None,
    },
];

impl ProfileSpec {
    /// Finds the profile spec whose alias matches `agent_id` (exact or `<alias>-...` prefix,
    /// preferring the longest matching alias).
    #[must_use]
    pub fn for_agent(agent_id: &str) -> Option<&'static Self> {
        Self::match_alias(agent_id).map(|(spec, _)| spec)
    }

    /// Finds the profile spec associated with the given profile directory environment key.
    #[must_use]
    pub fn for_env_key(key: &str) -> Option<&'static Self> {
        KNOWN_PROFILES.iter().find(|spec| spec.dir_env_key == key)
    }

    /// Finds the profile spec whose CLI binary matches `command`.
    #[must_use]
    pub fn for_binary(command: &str) -> Option<&'static Self> {
        KNOWN_PROFILES.iter().find(|spec| {
            spec.cli_dir_flag
                .is_some_and(|cli| cli.matches_binary(command))
        })
    }

    /// Applies profile CLI flags and isolation environment variables for `command`
    /// when an explicit profile directory is configured (via `dir_env_key` or `cli_dir_flag`).
    ///
    /// Default profiles without an isolated profile directory are left untouched so
    /// the CLI uses its native OS keyring / credential store.
    pub fn apply_to_launch(
        &self,
        command: &str,
        args: &mut Vec<String>,
        env: &mut BTreeMap<String, String>,
    ) {
        let Some(cli) = self.cli_dir_flag.filter(|cli| cli.matches_binary(command)) else {
            return;
        };
        let has_explicit_flag = cli.is_present(args);
        let dir_from_env = env
            .get(self.dir_env_key)
            .map(|v| v.trim())
            .filter(|v| !v.is_empty())
            .map(str::to_string);
        if !has_explicit_flag && dir_from_env.is_none() {
            return;
        }
        for &(key, val) in self.extra_env {
            env.entry(key.to_string())
                .or_insert_with(|| val.to_string());
        }
        if !has_explicit_flag && let Some(dir) = dir_from_env {
            args.push(cli.flag.to_string());
            args.push(dir);
        }
    }

    fn match_exact(agent_id: &str) -> Option<&'static Self> {
        KNOWN_PROFILES
            .iter()
            .find(|spec| spec.aliases.contains(&agent_id))
    }

    fn match_alias(agent_id: &str) -> Option<(&'static Self, &'static str)> {
        KNOWN_PROFILES
            .iter()
            .flat_map(|spec| spec.aliases.iter().map(move |&alias| (spec, alias)))
            .filter(|&(_, alias)| {
                agent_id == alias
                    || agent_id
                        .strip_prefix(alias)
                        .is_some_and(|rest| rest.starts_with('-'))
            })
            .max_by_key(|&(_, alias)| alias.len())
    }
}

/// Returns the canonical root agent ID associated with a known profile directory env key.
#[must_use]
pub fn root_agent_for_env_key(key: &str) -> Option<&'static str> {
    ProfileSpec::for_env_key(key).map(|spec| spec.root_agent_id)
}

/// Applies the matching [`ProfileSpec`] launch adjustments for `agent_id` / `command`.
pub fn apply_launch_spec(
    agent_id: Option<&str>,
    command: &str,
    args: &mut Vec<String>,
    env: &mut BTreeMap<String, String>,
) {
    let spec = agent_id
        .and_then(ProfileSpec::for_agent)
        .or_else(|| ProfileSpec::for_binary(command));
    if let Some(spec) = spec {
        spec.apply_to_launch(command, args, env);
    }
}

pub fn base_profiles_dir() -> PathBuf {
    default_aera_dir().join("profiles")
}

/// Known profile environment templates for standard AI agent providers.
pub fn known_profile_template(agent_id: &str) -> Option<BTreeMap<String, String>> {
    let spec = ProfileSpec::match_exact(agent_id)?;
    let mut map = BTreeMap::new();
    map.insert(spec.dir_env_key.into(), "~/aera/profiles/${id}".into());
    for &(key, val) in spec.extra_env {
        map.insert(key.into(), val.into());
    }
    Some(map)
}

pub fn generic_profile_template() -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    map.insert("AERA_PROFILE_DIR".into(), "~/aera/profiles/${id}".into());
    map
}

/// Sanitizes a profile name into a URL/file-safe slug (e.g. `"Work Account"` -> `"work-account"`).
pub fn sanitize_slug(name: &str) -> String {
    let lower = name.trim().to_ascii_lowercase();
    let mut result = String::new();
    let mut last_was_hyphen = false;

    for ch in lower.chars() {
        if ch.is_ascii_alphanumeric() {
            result.push(ch);
            last_was_hyphen = false;
        } else if !last_was_hyphen {
            result.push('-');
            last_was_hyphen = true;
        }
    }

    let trimmed = result.trim_matches('-');
    if trimmed.is_empty() {
        "profile".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Determines the base/root agent ID without profile-specific slug suffixes.
pub fn root_agent_id(agent_id: &str, profile: Option<&str>) -> String {
    if let Some(p) = profile.map(str::trim).filter(|p| !p.is_empty()) {
        let slug = sanitize_slug(p);
        let suffix = format!("-{slug}");
        if let Some(prefix) = agent_id.strip_suffix(&suffix)
            && !prefix.is_empty()
        {
            return prefix.to_string();
        }
    }

    if let Some((_, matched_alias)) = ProfileSpec::match_alias(agent_id) {
        return matched_alias.to_string();
    }

    agent_id.to_string()
}

/// Returns the environment variable mapping for a specified agent and profile ID.
pub fn profile_environment(agent_id: &str, profile_id: &str) -> BTreeMap<String, String> {
    let root_id = root_agent_id(agent_id, None);
    let template = known_profile_template(agent_id)
        .or_else(|| known_profile_template(&root_id))
        .unwrap_or_else(generic_profile_template);

    template
        .into_iter()
        .map(|(k, v)| (k, v.replace("${id}", profile_id)))
        .collect()
}

/// Expands `~` / `~/` in environment values and ensures directories exist on disk
/// for `*_HOME`, `*_DIR`, or paths under `~/aera/profiles/`.
pub fn resolve_environment(env: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    if env.is_empty() {
        return BTreeMap::new();
    }

    let home_dir = aera_ui::home_dir().unwrap_or_else(std::env::temp_dir);
    let profiles_dir = home_dir.join("aera").join("profiles");

    let mut resolved = BTreeMap::new();
    for (key, val) in env {
        let expanded_path = aera_ui::expand_tilde_with_home(val, Some(&home_dir));

        if key.ends_with("_HOME")
            || key.ends_with("_DIR")
            || expanded_path.starts_with(&profiles_dir)
        {
            let _ = fs::create_dir_all(&expanded_path);
        }

        resolved.insert(key.clone(), expanded_path.to_string_lossy().into_owned());
    }

    resolved
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_profile_slugs() {
        assert_eq!(sanitize_slug("Work Account"), "work-account");
        assert_eq!(sanitize_slug("  Personal #1! "), "personal-1");
        assert_eq!(sanitize_slug("---"), "profile");
    }

    #[test]
    fn resolves_root_id_and_profile_env() {
        assert_eq!(
            root_agent_id("antigravity-acp-work", Some("Work")),
            "antigravity-acp"
        );
        assert_eq!(root_agent_id("codex-acp-personal", None), "codex-acp");

        let env = profile_environment("antigravity-acp", "antigravity-acp-work");
        assert_eq!(
            env.get("GEMINI_HOME").map(String::as_str),
            Some("~/aera/profiles/antigravity-acp-work")
        );
        assert_eq!(
            env.get("AGY_ACP_FORCE_FILE_STORAGE").map(String::as_str),
            Some("1")
        );
        assert_eq!(
            env.get("AGY_CLI_FORCE_FILE_TOKEN_STORAGE")
                .map(String::as_str),
            Some("1")
        );

        let claude_env = profile_environment("claude-code-acp", "claude-code-acp-work");
        assert_eq!(
            claude_env.get("CLAUDE_CONFIG_DIR").map(String::as_str),
            Some("~/aera/profiles/claude-code-acp-work")
        );

        let codex_env = profile_environment("codex-acp", "codex-acp-work");
        assert_eq!(
            codex_env.get("CODEX_HOME").map(String::as_str),
            Some("~/aera/profiles/codex-acp-work")
        );
    }

    #[test]
    fn resolves_tilde_and_creates_profile_dir() {
        let unique = format!("aera-profile-test-{}", std::process::id());
        let mut env = BTreeMap::new();
        let target = std::env::temp_dir().join(&unique);
        let _ = fs::remove_dir_all(&target);
        env.insert(
            "GEMINI_HOME".to_string(),
            target.to_string_lossy().into_owned(),
        );

        let resolved = resolve_environment(&env);
        assert!(target.is_dir());
        assert_eq!(
            resolved.get("GEMINI_HOME").map(String::as_str),
            Some(target.to_string_lossy().as_ref())
        );
        let _ = fs::remove_dir_all(&target);
    }

    #[test]
    fn profile_spec_resolves_env_keys_and_launch_overrides() {
        assert_eq!(
            root_agent_for_env_key("GEMINI_HOME"),
            Some("antigravity-acp")
        );
        assert_eq!(
            root_agent_for_env_key("CLAUDE_CONFIG_DIR"),
            Some("claude-code-acp")
        );
        assert_eq!(root_agent_for_env_key("CODEX_HOME"), Some("codex-acp"));
        assert_eq!(root_agent_for_env_key("UNKNOWN_HOME"), None);

        let mut env = BTreeMap::new();
        env.insert(
            "GEMINI_HOME".to_string(),
            "/Users/alice/aera/profiles/antigravity-acp-work".to_string(),
        );
        let mut args = vec!["acp".to_string(), "--process-per-session".to_string()];
        let mut launch_env = env.clone();
        apply_launch_spec(
            Some("antigravity-acp-work"),
            "/Users/alice/aera/bin/antigravity-acp/1.5.29/antigravity",
            &mut args,
            &mut launch_env,
        );
        assert_eq!(
            args,
            vec![
                "acp",
                "--process-per-session",
                "--gemini-dir",
                "/Users/alice/aera/profiles/antigravity-acp-work",
            ]
        );
        assert_eq!(
            launch_env
                .get("AGY_CLI_FORCE_FILE_TOKEN_STORAGE")
                .map(String::as_str),
            Some("1")
        );

        let mut win_args = vec!["acp".to_string(), "--process-per-session".to_string()];
        let mut win_env = BTreeMap::from([(
            "GEMINI_HOME".to_string(),
            r"C:\Users\max\aera\profiles\antigravity-acp-work".to_string(),
        )]);
        apply_launch_spec(
            Some("antigravity-acp-work"),
            r"C:\Users\max\aera\bin\antigravity-acp\1.5.32\cli_windows_x64.exe",
            &mut win_args,
            &mut win_env,
        );
        assert_eq!(
            win_args,
            vec![
                "acp",
                "--process-per-session",
                "--gemini-dir",
                r"C:\Users\max\aera\profiles\antigravity-acp-work",
            ]
        );
        assert_eq!(
            win_env
                .get("AGY_CLI_FORCE_FILE_TOKEN_STORAGE")
                .map(String::as_str),
            Some("1")
        );

        let mut explicit_args = vec!["acp".to_string(), "--gemini_dir=/custom".to_string()];
        let mut explicit_env = BTreeMap::new();
        apply_launch_spec(
            None,
            "/Users/alice/aera/bin/antigravity-acp/1.5.29/antigravity",
            &mut explicit_args,
            &mut explicit_env,
        );
        assert_eq!(explicit_args, vec!["acp", "--gemini_dir=/custom"]);
        assert_eq!(
            explicit_env
                .get("AGY_CLI_FORCE_FILE_TOKEN_STORAGE")
                .map(String::as_str),
            Some("1")
        );
        assert_eq!(
            explicit_env
                .get("AGY_ACP_FORCE_FILE_STORAGE")
                .map(String::as_str),
            Some("1")
        );

        let mut default_args = vec!["acp".to_string(), "--process-per-session".to_string()];
        let mut default_env = BTreeMap::new();
        apply_launch_spec(
            Some("antigravity-acp"),
            "/Users/alice/aera/bin/antigravity-acp/1.5.32/antigravity",
            &mut default_args,
            &mut default_env,
        );
        assert_eq!(default_args, vec!["acp", "--process-per-session"]);
        assert!(!default_env.contains_key("AGY_CLI_FORCE_FILE_TOKEN_STORAGE"));
        assert!(!default_env.contains_key("AGY_ACP_FORCE_FILE_STORAGE"));

        let mut blank_dir_args = vec!["acp".to_string(), "--process-per-session".to_string()];
        let mut blank_dir_env = BTreeMap::from([("GEMINI_HOME".to_string(), "   ".to_string())]);
        apply_launch_spec(
            Some("antigravity-acp"),
            r"C:\Users\max\aera\bin\antigravity-acp\1.5.32\cli_windows_x64.exe",
            &mut blank_dir_args,
            &mut blank_dir_env,
        );
        assert_eq!(blank_dir_args, vec!["acp", "--process-per-session"]);
        assert!(!blank_dir_env.contains_key("AGY_CLI_FORCE_FILE_TOKEN_STORAGE"));
        assert!(!blank_dir_env.contains_key("AGY_ACP_FORCE_FILE_STORAGE"));

        let mut legacy_args = Vec::new();
        let mut legacy_env = env.clone();
        apply_launch_spec(
            Some("antigravity-acp"),
            "/Users/alice/aera/bin/antigravity-acp/1.5.2/agy_acp_server.par",
            &mut legacy_args,
            &mut legacy_env,
        );
        assert_eq!(legacy_args, Vec::<String>::new());
        assert!(!legacy_env.contains_key("AGY_CLI_FORCE_FILE_TOKEN_STORAGE"));

        let mut claude_args = Vec::new();
        let mut claude_env = env;
        apply_launch_spec(
            Some("claude-code-acp"),
            "/Users/alice/aera/bin/claude-code-acp/1.0.0/claude-code-acp",
            &mut claude_args,
            &mut claude_env,
        );
        assert_eq!(claude_args, Vec::<String>::new());
        assert!(!claude_env.contains_key("AGY_CLI_FORCE_FILE_TOKEN_STORAGE"));
    }
}
