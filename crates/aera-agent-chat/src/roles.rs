//! Reusable agent roles (presets) with system prompt and prompt mode.
//!
//! Kept decoupled from GPUI rendering so composition and normalization can be
//! unit-tested without a window.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::acp_client::{AgentSystemPromptConfig, AgentSystemPromptMode};

/// A reusable agent role preset configurable in Settings and selectable per launch.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AgentRole {
    /// Stable unique slug identifier (e.g. `"code-reviewer"`, `"perf-profiler"`).
    pub id: String,
    /// Human-readable display name shown in the Role pill, header badge, and Settings.
    pub name: String,
    /// Optional short one-line summary shown in menus and Settings.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// Role-specific system instructions.
    pub system_prompt: String,
    /// Whether this role appends to the global/built-in prompt or overrides it.
    pub mode: AgentSystemPromptMode,
}

impl Default for AgentRole {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            description: String::new(),
            system_prompt: String::new(),
            mode: AgentSystemPromptMode::Append,
        }
    }
}

/// Sanitizes an arbitrary label into a lowercase ASCII slug suitable for a role ID.
#[must_use]
pub fn sanitize_role_slug(input: &str) -> String {
    let mut slug = String::with_capacity(input.len().min(32));
    let mut prev_dash = false;
    for ch in input.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !slug.is_empty() {
            slug.push('-');
            prev_dash = true;
        }
        if slug.len() >= 32 {
            break;
        }
    }
    while slug.ends_with('-') {
        slug.pop();
    }
    if slug.is_empty() {
        "role".to_string()
    } else {
        slug
    }
}

/// Generates a unique slug ID for a new role given `existing_ids`.
#[must_use]
pub fn unique_role_id(name: &str, existing_ids: &[String]) -> String {
    let base = sanitize_role_slug(name);
    if !existing_ids.iter().any(|id| id == &base) {
        return base;
    }
    for n in 2usize.. {
        let candidate = format!("{base}-{n}");
        if !existing_ids.iter().any(|id| id == &candidate) {
            return candidate;
        }
    }
    base
}

/// Returns the four starter roles shipped out of the box.
#[must_use]
pub fn default_agent_roles() -> Vec<AgentRole> {
    vec![
        AgentRole {
            id: "code-reviewer".to_string(),
            name: "Code Reviewer".to_string(),
            description: "Bugs, edge cases, security, and maintainability review".to_string(),
            system_prompt: "Act as a thorough, pragmatic senior code reviewer. Prioritize correctness bugs, edge cases, race conditions, security flaws, and maintainability hazards over style nitpicks. Cite concrete file paths and line numbers, explain why each finding matters, and suggest minimal, idiomatic fixes before editing files unless asked to apply changes directly.".to_string(),
            mode: AgentSystemPromptMode::Append,
        },
        AgentRole {
            id: "perf-profiler".to_string(),
            name: "Performance Profiler".to_string(),
            description: "Measure-first CPU, memory, and allocation optimization".to_string(),
            system_prompt: "Act as a systems performance engineer. Never optimize blindly: first profile or benchmark with the right tool for the stack (e.g., valgrind, perf, Instruments, cargo bench, hyperfine, flamegraph, language profilers) to locate real CPU, memory, and allocation bottlenecks. Identify redundant allocations, lock contention, and hot-path regressions, apply clean idiomatic fixes, and verify improvements with before/after measurements.".to_string(),
            mode: AgentSystemPromptMode::Append,
        },
        AgentRole {
            id: "architect".to_string(),
            name: "Architect".to_string(),
            description: "System design, module boundaries, and trade-off analysis".to_string(),
            system_prompt: "Act as a principal software architect. Focus on clean module boundaries, data flow, failure modes, scalability, and long-term maintainability. Surface hidden trade-offs and propose concrete, minimal designs with clear interfaces before jumping into implementation.".to_string(),
            mode: AgentSystemPromptMode::Append,
        },
        AgentRole {
            id: "debugger".to_string(),
            name: "Debugger".to_string(),
            description: "Hypothesis-driven root-cause investigation and regression tests".to_string(),
            system_prompt: "Act as a methodical debugging specialist. Reproduce the failure first, form explicit hypotheses, gather targeted evidence to isolate the root cause rather than patching symptoms, apply the minimal fix, and add a focused regression test verifying the bug cannot recur.".to_string(),
            mode: AgentSystemPromptMode::Append,
        },
    ]
}

/// Normalizes a list of roles: trims text fields, drops entries with empty names,
/// and guarantees non-empty unique slug IDs.
#[must_use]
pub fn normalize_agent_roles(roles: Vec<AgentRole>) -> Vec<AgentRole> {
    let mut seen: HashSet<String> = HashSet::with_capacity(roles.len());
    let mut out = Vec::with_capacity(roles.len());
    for mut role in roles {
        role.name = role.name.trim().to_string();
        if role.name.is_empty() {
            continue;
        }
        role.description = role.description.trim().to_string();
        role.system_prompt = role.system_prompt.trim().to_string();

        let raw_id = role.id.trim();
        let base_id = if raw_id.is_empty() {
            sanitize_role_slug(&role.name)
        } else {
            sanitize_role_slug(raw_id)
        };
        let mut final_id = base_id.clone();
        if !seen.insert(final_id.clone()) {
            for n in 2usize.. {
                let candidate = format!("{base_id}-{n}");
                if seen.insert(candidate.clone()) {
                    final_id = candidate;
                    break;
                }
            }
        }
        role.id = final_id;
        out.push(role);
    }
    out
}

/// Composes the effective ACP system prompt from the global prompt setting and an
/// optional selected role.
///
/// - When no role is selected (or the role's prompt is blank), returns `global`.
/// - When the role uses [`AgentSystemPromptMode::Override`], the role completely
///   replaces the global prompt and requests `Override` mode.
/// - When the role uses [`AgentSystemPromptMode::Append`], it appends to a non-empty
///   global prompt (preserving the global mode) or stands alone in `Append` mode.
#[must_use]
pub fn compose_system_prompt(
    global: Option<&AgentSystemPromptConfig>,
    role: Option<&AgentRole>,
) -> Option<AgentSystemPromptConfig> {
    let global_clean = global.and_then(|g| {
        let trimmed = g.text.trim();
        (!trimmed.is_empty()).then(|| AgentSystemPromptConfig {
            text: trimmed.to_string(),
            mode: g.mode,
        })
    });
    let role_clean = role.and_then(|r| {
        let trimmed = r.system_prompt.trim();
        (!trimmed.is_empty()).then_some((trimmed, r.mode))
    });

    match (global_clean, role_clean) {
        (None, None) => None,
        (Some(g), None) => Some(g),
        (_, Some((role_text, AgentSystemPromptMode::Override))) => Some(AgentSystemPromptConfig {
            text: role_text.to_string(),
            mode: AgentSystemPromptMode::Override,
        }),
        (None, Some((role_text, AgentSystemPromptMode::Append))) => Some(AgentSystemPromptConfig {
            text: role_text.to_string(),
            mode: AgentSystemPromptMode::Append,
        }),
        (Some(g), Some((role_text, AgentSystemPromptMode::Append))) => {
            Some(AgentSystemPromptConfig {
                text: format!("{}\n\n{role_text}", g.text),
                mode: g.mode,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_roles_are_normalized_and_unique() {
        let defaults = default_agent_roles();
        assert_eq!(defaults.len(), 4);
        let normalized = normalize_agent_roles(defaults.clone());
        assert_eq!(normalized, defaults);
        assert_eq!(normalized[0].id, "code-reviewer");
        assert_eq!(normalized[1].id, "perf-profiler");
        assert_eq!(normalized[2].id, "architect");
        assert_eq!(normalized[3].id, "debugger");
    }

    #[test]
    fn normalize_deduplicates_ids_trims_and_drops_unnamed() {
        let raw = vec![
            AgentRole {
                id: String::new(),
                name: "  Boss Mode!  ".into(),
                description: "  Strict  ".into(),
                system_prompt: "  Ship fast  ".into(),
                mode: AgentSystemPromptMode::Append,
            },
            AgentRole {
                id: "boss-mode".into(),
                name: "Boss Mode Copy".into(),
                description: String::new(),
                system_prompt: "Check tests".into(),
                mode: AgentSystemPromptMode::Override,
            },
            AgentRole {
                id: "empty".into(),
                name: "   ".into(),
                ..Default::default()
            },
        ];
        let out = normalize_agent_roles(raw);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].id, "boss-mode");
        assert_eq!(out[0].name, "Boss Mode!");
        assert_eq!(out[0].description, "Strict");
        assert_eq!(out[0].system_prompt, "Ship fast");
        assert_eq!(out[1].id, "boss-mode-2");
    }

    #[test]
    fn compose_system_prompt_handles_append_override_and_empty() {
        let global_append = AgentSystemPromptConfig {
            text: "Follow AGENTS.md".into(),
            mode: AgentSystemPromptMode::Append,
        };
        let global_override = AgentSystemPromptConfig {
            text: "Custom base".into(),
            mode: AgentSystemPromptMode::Override,
        };
        let role_append = AgentRole {
            id: "r1".into(),
            name: "Reviewer".into(),
            system_prompt: "Review carefully".into(),
            mode: AgentSystemPromptMode::Append,
            ..Default::default()
        };
        let role_override = AgentRole {
            id: "r2".into(),
            name: "Strict".into(),
            system_prompt: "Only output JSON".into(),
            mode: AgentSystemPromptMode::Override,
            ..Default::default()
        };
        let role_empty = AgentRole {
            id: "r3".into(),
            name: "Avatar Only".into(),
            system_prompt: "   ".into(),
            ..Default::default()
        };

        assert_eq!(compose_system_prompt(None, None), None);
        assert_eq!(
            compose_system_prompt(Some(&global_append), None),
            Some(global_append.clone())
        );
        assert_eq!(
            compose_system_prompt(Some(&global_append), Some(&role_empty)),
            Some(global_append.clone())
        );
        assert_eq!(
            compose_system_prompt(Some(&global_append), Some(&role_append)),
            Some(AgentSystemPromptConfig {
                text: "Follow AGENTS.md\n\nReview carefully".into(),
                mode: AgentSystemPromptMode::Append,
            })
        );
        assert_eq!(
            compose_system_prompt(Some(&global_override), Some(&role_append)),
            Some(AgentSystemPromptConfig {
                text: "Custom base\n\nReview carefully".into(),
                mode: AgentSystemPromptMode::Override,
            })
        );
        assert_eq!(
            compose_system_prompt(Some(&global_append), Some(&role_override)),
            Some(AgentSystemPromptConfig {
                text: "Only output JSON".into(),
                mode: AgentSystemPromptMode::Override,
            })
        );
    }
}
