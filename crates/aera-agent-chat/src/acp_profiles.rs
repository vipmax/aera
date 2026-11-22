//! Isolated agent account profiles stored under `~/aera/profiles/<profile_id>`.
//!
//! Ported from AnyDiff's `AgentProfileService` so each agent can have multiple
//! isolated accounts (e.g. Work / Personal) with separate `GEMINI_HOME`,
//! `CLAUDE_CONFIG_DIR`, `CODEX_HOME`, or `AERA_PROFILE_DIR`.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use crate::acp_registry::default_aera_dir;

pub fn base_profiles_dir() -> PathBuf {
    default_aera_dir().join("profiles")
}

/// Known profile environment templates for standard AI agent providers.
pub fn known_profile_template(agent_id: &str) -> Option<BTreeMap<String, String>> {
    let mut map = BTreeMap::new();
    match agent_id {
        "antigravity-acp" | "antigravity" | "agy" | "gemini" | "gemini-cli" => {
            map.insert("GEMINI_HOME".into(), "~/aera/profiles/${id}".into());
            map.insert("AGY_ACP_FORCE_FILE_STORAGE".into(), "1".into());
            Some(map)
        }
        "claude" | "claude-code-acp" | "claude-acp" => {
            map.insert("CLAUDE_CONFIG_DIR".into(), "~/aera/profiles/${id}".into());
            Some(map)
        }
        "codex" | "codex-acp" => {
            map.insert("CODEX_HOME".into(), "~/aera/profiles/${id}".into());
            Some(map)
        }
        _ => None,
    }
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

    let known_keys = [
        "antigravity-acp",
        "claude-code-acp",
        "antigravity",
        "gemini-cli",
        "claude-acp",
        "codex-acp",
        "claude",
        "gemini",
        "codex",
        "agy",
    ];
    for key in known_keys {
        if agent_id == key || agent_id.starts_with(&format!("{key}-")) {
            return key.to_string();
        }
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

    let home_dir = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let home_str = home_dir.to_string_lossy();

    let mut resolved = BTreeMap::new();
    for (key, val) in env {
        let expanded = if val == "~" {
            home_str.to_string()
        } else if let Some(rest) = val.strip_prefix("~/") {
            home_dir.join(rest).to_string_lossy().into_owned()
        } else {
            val.clone()
        };

        if key.ends_with("_HOME")
            || key.ends_with("_DIR")
            || expanded.contains("/aera/profiles/")
        {
            let _ = fs::create_dir_all(&expanded);
        }

        resolved.insert(key.clone(), expanded);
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
}
