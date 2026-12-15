//! Profile synchronization rules, manifest digests, and zero-dependency glob matching.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone)]
pub struct ProfileSyncRule {
    pub root_agent_id: &'static str,
    pub include_globs: &'static [&'static str],
    pub exclude_globs: &'static [&'static str],
    pub max_file_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileFileDigest {
    pub rel_path: String,
    pub sha256: [u8; 32],
    pub size: u64,
    pub mtime_unix_secs: i64,
    pub unix_mode: u32,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProfileSyncMode {
    /// Delta-sync from Mac to server + sync-back when OAuth tokens rotate on the server.
    #[default]
    BidirectionalSync,
    /// Authenticate and store profile exclusively on the server (avoids rotating refresh-token races).
    RemoteOnly,
}

pub const DEFAULT_MAX_PROFILE_FILE_BYTES: u64 = 1024 * 1024; // 1 MiB

#[must_use]
pub fn sync_rule_for_agent(root_agent_id: &str) -> ProfileSyncRule {
    match root_agent_id {
        "claude-code-acp" => ProfileSyncRule {
            root_agent_id: "claude-code-acp",
            include_globs: &[
                ".credentials.json",
                "settings.json",
                "CLAUDE.md",
                ".mcp.json",
            ],
            exclude_globs: &["projects/**", "debug/**", "todos/**", "*.log", "*.db*"],
            max_file_bytes: DEFAULT_MAX_PROFILE_FILE_BYTES,
        },
        "codex-acp" => ProfileSyncRule {
            root_agent_id: "codex-acp",
            include_globs: &["auth.json", "config.toml", "instructions.md"],
            exclude_globs: &["sessions/**", "log/**"],
            max_file_bytes: DEFAULT_MAX_PROFILE_FILE_BYTES,
        },
        "antigravity-acp" | "antigravity" | "gemini" => ProfileSyncRule {
            root_agent_id: "antigravity-acp",
            include_globs: &[
                "*.json",
                "settings.json",
                "antigravity-oauth-token",
                "jetski-standalone-oauth-token",
                "antigravity-cli/antigravity-oauth-token",
                "antigravity-cli/settings.json",
            ],
            exclude_globs: &[
                "brain/**",
                "cache/**",
                "conversations/**",
                "crashes/**",
                "log/**",
                "logs/**",
                "builtin/**",
                "presence/**",
                "annotations/**",
                "implicit/**",
                "*.sock",
                "*.db*",
            ],
            max_file_bytes: DEFAULT_MAX_PROFILE_FILE_BYTES,
        },
        _ => ProfileSyncRule {
            root_agent_id: "*",
            include_globs: &["**"],
            exclude_globs: &["*.db*", "*.log", "cache/**", "tmp/**"],
            max_file_bytes: DEFAULT_MAX_PROFILE_FILE_BYTES,
        },
    }
}

/// Checks whether a relative POSIX path (e.g. `.credentials.json` or `sub/settings.json`)
/// and file size match `rule`.
#[must_use]
pub fn matches_sync_rule(rule: &ProfileSyncRule, rel_path: &str, file_size: u64) -> bool {
    if rel_path.is_empty() || file_size > rule.max_file_bytes {
        return false;
    }
    let norm = rel_path.trim_start_matches("./");
    if norm.is_empty()
        || norm.starts_with('/')
        || norm.split('/').any(|seg| seg == ".." || seg.is_empty())
    {
        return false;
    }

    if rule
        .exclude_globs
        .iter()
        .any(|pat| glob_match_path(pat, norm))
    {
        return false;
    }

    rule.include_globs
        .iter()
        .any(|pat| glob_match_path(pat, norm))
}

/// Lightweight path glob matcher supporting `**`, `*`, and `?` over `/` segments.
///
/// Patterns without `/` also match the basename if the pattern starts with `*` (e.g. `*.db*`),
/// while explicit names (e.g. `settings.json`) match either root-relative or exact path.
#[must_use]
pub fn glob_match_path(pattern: &str, path: &str) -> bool {
    let pat_segs: Vec<&str> = pattern.split('/').filter(|s| !s.is_empty()).collect();
    let path_segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    if pat_segs.is_empty() || path_segs.is_empty() {
        return false;
    }

    // For single-segment patterns starting with wildcard like `*.log` or `*.db*`,
    // match against any trailing basename segment so caches/logs in nested dirs are caught.
    if pat_segs.len() == 1
        && pat_segs[0].starts_with('*')
        && pat_segs[0] != "**"
        && let Some(last) = path_segs.last()
    {
        return glob_match_segment(pat_segs[0], last);
    }

    match_segments(&pat_segs, &path_segs)
}

fn match_segments(pat: &[&str], path: &[&str]) -> bool {
    let mut pi = 0usize;
    let mut si = 0usize;
    let mut star_pi: Option<usize> = None;
    let mut star_si = 0usize;

    while si < path.len() {
        if pi < pat.len() && pat[pi] == "**" {
            star_pi = Some(pi);
            star_si = si;
            pi += 1;
        } else if pi < pat.len() && glob_match_segment(pat[pi], path[si]) {
            pi += 1;
            si += 1;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            star_si += 1;
            si = star_si;
        } else {
            return false;
        }
    }

    while pi < pat.len() && pat[pi] == "**" {
        pi += 1;
    }
    pi == pat.len()
}

fn glob_match_segment(pat: &str, text: &str) -> bool {
    let p = pat.as_bytes();
    let s = text.as_bytes();
    let mut pi = 0usize;
    let mut si = 0usize;
    let mut star_pi: Option<usize> = None;
    let mut star_si = 0usize;

    while si < s.len() {
        if pi < p.len() && (p[pi] == b'?' || p[pi] == s[si]) {
            pi += 1;
            si += 1;
        } else if pi < p.len() && p[pi] == b'*' {
            star_pi = Some(pi);
            star_si = si;
            pi += 1;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            star_si += 1;
            si = star_si;
        } else {
            return false;
        }
    }

    while pi < p.len() && p[pi] == b'*' {
        pi += 1;
    }
    pi == p.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_rule_allows_credentials_and_excludes_logs_and_dbs() {
        let rule = sync_rule_for_agent("claude-code-acp");
        assert!(matches_sync_rule(&rule, ".credentials.json", 512));
        assert!(matches_sync_rule(&rule, "settings.json", 512));
        assert!(matches_sync_rule(&rule, "CLAUDE.md", 1024));
        assert!(!matches_sync_rule(&rule, "projects/foo/session.jsonl", 128));
        assert!(!matches_sync_rule(&rule, "debug/trace.log", 64));
        assert!(!matches_sync_rule(&rule, "state.db-wal", 64));
        assert!(!matches_sync_rule(&rule, "random.bin", 64));
        assert!(!matches_sync_rule(
            &rule,
            ".credentials.json",
            DEFAULT_MAX_PROFILE_FILE_BYTES + 1
        ));
    }

    #[test]
    fn codex_and_antigravity_rules_filter_correctly() {
        let codex = sync_rule_for_agent("codex-acp");
        assert!(matches_sync_rule(&codex, "auth.json", 256));
        assert!(matches_sync_rule(&codex, "config.toml", 256));
        assert!(!matches_sync_rule(&codex, "sessions/abc.json", 256));
        assert!(!matches_sync_rule(&codex, "log/run.txt", 256));

        let ag = sync_rule_for_agent("antigravity-acp");
        assert!(matches_sync_rule(&ag, "oauth_creds.json", 512));
        assert!(matches_sync_rule(&ag, "settings.json", 512));
        assert!(matches_sync_rule(
            &ag,
            "antigravity-cli/antigravity-oauth-token",
            1768
        ));
        assert!(matches_sync_rule(
            &ag,
            "jetski-standalone-oauth-token",
            1768
        ));
        assert!(!matches_sync_rule(&ag, "brain/conv/transcript.json", 512));
        assert!(!matches_sync_rule(&ag, "conversations/abc.meta", 128));
        assert!(!matches_sync_rule(&ag, "log/acp-server.log", 128));
        assert!(!matches_sync_rule(&ag, "cache/tokens.json", 512));
        assert!(!matches_sync_rule(&ag, "aera.db", 512));
        assert!(!matches_sync_rule(&ag, "daemon.sock", 0));

        let ag_alias = sync_rule_for_agent("antigravity");
        assert_eq!(ag_alias.root_agent_id, "antigravity-acp");
        assert!(!matches_sync_rule(&ag_alias, "conversations/123.meta", 64));
    }

    #[test]
    fn generic_rule_rejects_traversal_and_oversized_files() {
        let rule = sync_rule_for_agent("custom-agent");
        assert!(matches_sync_rule(&rule, "nested/token.json", 128));
        assert!(!matches_sync_rule(&rule, "../etc/passwd", 128));
        assert!(!matches_sync_rule(&rule, "/abs/path", 128));
        assert!(!matches_sync_rule(&rule, "cache/foo", 128));
        assert!(!matches_sync_rule(&rule, "app.db-shm", 128));
    }
}
