//! Lightweight zero-dependency OpenSSH client config (`~/.ssh/config`) parser with `Include` support.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use crate::client::RemoteHostConfig;
use crate::protocol::profile::glob_match_path;
use crate::protocol::rpc::RemoteHostId;

const MAX_INCLUDE_DEPTH: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshConfigHostEntry {
    pub alias: String,
    pub hostname: Option<String>,
    pub user: Option<String>,
    pub port: Option<u16>,
    pub identity_files: Vec<String>,
    pub proxy_jump: Option<String>,
    pub forward_agent: Option<bool>,
}

impl SshConfigHostEntry {
    #[must_use]
    pub fn to_remote_host_config(&self) -> RemoteHostConfig {
        let sanitized: String = self
            .alias
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        RemoteHostConfig {
            id: RemoteHostId(format!("ssh-{sanitized}")),
            name: self.alias.clone(),
            ssh_target: self.alias.clone(),
            port: self.port,
            identity_file: self.identity_files.first().cloned(),
            extra_ssh_args: Vec::new(),
            default_cwd: None,
            auto_sync_profiles: true,
            upload_binary_over_ssh: false,
        }
    }
}

#[derive(Debug, Default)]
pub struct SshConfigParser;

impl SshConfigParser {
    /// Parses the current user's `~/.ssh/config` (and included files).
    ///
    /// Returns an empty list under `cfg(test)` so tests never read real user SSH configs.
    #[must_use]
    pub fn parse_user_ssh_config() -> Vec<SshConfigHostEntry> {
        if cfg!(test) {
            return Vec::new();
        }
        let Some(home_path) = crate::client::home_dir() else {
            return Vec::new();
        };
        let ssh_dir = home_path.join(".ssh");
        let config_path = ssh_dir.join("config");
        if !config_path.is_file() {
            return Vec::new();
        }
        Self::parse_file_with_home(&config_path, &ssh_dir, Some(&home_path))
    }

    #[must_use]
    pub fn parse_file(config_path: &Path, ssh_dir: &Path) -> Vec<SshConfigHostEntry> {
        Self::parse_file_with_home(config_path, ssh_dir, None)
    }

    #[must_use]
    pub fn parse_file_with_home(
        config_path: &Path,
        ssh_dir: &Path,
        home_dir: Option<&Path>,
    ) -> Vec<SshConfigHostEntry> {
        let mut ordered_aliases = Vec::new();
        let mut by_alias: HashMap<String, SshConfigHostEntry> = HashMap::new();
        let mut visited = HashSet::new();

        parse_recursive(
            config_path,
            ssh_dir,
            home_dir,
            0,
            &mut visited,
            &mut ordered_aliases,
            &mut by_alias,
        );

        ordered_aliases
            .into_iter()
            .filter_map(|alias| by_alias.remove(&alias))
            .collect()
    }
}

fn parse_recursive(
    file_path: &Path,
    ssh_dir: &Path,
    home_dir: Option<&Path>,
    depth: usize,
    visited: &mut HashSet<PathBuf>,
    ordered_aliases: &mut Vec<String>,
    by_alias: &mut HashMap<String, SshConfigHostEntry>,
) {
    if depth > MAX_INCLUDE_DEPTH {
        return;
    }
    let canonical = fs::canonicalize(file_path).unwrap_or_else(|_| file_path.to_path_buf());
    if !visited.insert(canonical) {
        return;
    }
    let Ok(raw) = fs::read_to_string(file_path) else {
        return;
    };

    let mut current_hosts: Vec<String> = Vec::new();

    for line in raw.lines() {
        let trimmed = strip_comment(line).trim();
        if trimmed.is_empty() {
            continue;
        }

        let Some((keyword_raw, rest_raw)) = split_keyword_and_args(trimmed) else {
            continue;
        };
        let keyword = keyword_raw.to_ascii_lowercase();
        let rest = rest_raw.trim();

        match keyword.as_str() {
            "include" => {
                for pattern in tokenize_args(rest) {
                    for inc_path in expand_include_paths(&pattern, ssh_dir, home_dir) {
                        parse_recursive(
                            &inc_path,
                            ssh_dir,
                            home_dir,
                            depth + 1,
                            visited,
                            ordered_aliases,
                            by_alias,
                        );
                    }
                }
            }
            "host" => {
                current_hosts.clear();
                for token in tokenize_args(rest) {
                    if !token.is_empty() && !is_wildcard_or_negated(&token) {
                        if !by_alias.contains_key(&token) {
                            ordered_aliases.push(token.clone());
                            by_alias.insert(
                                token.clone(),
                                SshConfigHostEntry {
                                    alias: token.clone(),
                                    hostname: None,
                                    user: None,
                                    port: None,
                                    identity_files: Vec::new(),
                                    proxy_jump: None,
                                    forward_agent: None,
                                },
                            );
                        }
                        current_hosts.push(token);
                    }
                }
            }
            "match" => {
                // `Match` blocks are conditional; stop applying to prior `Host` aliases.
                current_hosts.clear();
            }
            "hostname" => {
                if let Some(val) = tokenize_args(rest).into_iter().next() {
                    for alias in &current_hosts {
                        if let Some(entry) = by_alias.get_mut(alias)
                            && entry.hostname.is_none()
                        {
                            entry.hostname = Some(val.clone());
                        }
                    }
                }
            }
            "user" => {
                if let Some(val) = tokenize_args(rest).into_iter().next() {
                    for alias in &current_hosts {
                        if let Some(entry) = by_alias.get_mut(alias)
                            && entry.user.is_none()
                        {
                            entry.user = Some(val.clone());
                        }
                    }
                }
            }
            "port" => {
                if let Some(val) = tokenize_args(rest).into_iter().next()
                    && let Ok(port) = val.parse::<u16>()
                {
                    for alias in &current_hosts {
                        if let Some(entry) = by_alias.get_mut(alias)
                            && entry.port.is_none()
                        {
                            entry.port = Some(port);
                        }
                    }
                }
            }
            "identityfile" => {
                if let Some(val) = tokenize_args(rest).into_iter().next() {
                    for alias in &current_hosts {
                        if let Some(entry) = by_alias.get_mut(alias)
                            && !entry.identity_files.contains(&val)
                        {
                            entry.identity_files.push(val.clone());
                        }
                    }
                }
            }
            "proxyjump" => {
                if !rest.is_empty() {
                    let val = unquote(rest);
                    for alias in &current_hosts {
                        if let Some(entry) = by_alias.get_mut(alias)
                            && entry.proxy_jump.is_none()
                        {
                            entry.proxy_jump = Some(val.clone());
                        }
                    }
                }
            }
            "forwardagent" => {
                if let Some(val) = tokenize_args(rest).into_iter().next() {
                    let parsed = match val.to_ascii_lowercase().as_str() {
                        "yes" | "true" => Some(true),
                        "no" | "false" => Some(false),
                        _ => None,
                    };
                    if let Some(flag) = parsed {
                        for alias in &current_hosts {
                            if let Some(entry) = by_alias.get_mut(alias)
                                && entry.forward_agent.is_none()
                            {
                                entry.forward_agent = Some(flag);
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

fn is_wildcard_or_negated(host_pat: &str) -> bool {
    host_pat.starts_with('!') || host_pat.contains('*') || host_pat.contains('?')
}

fn strip_comment(line: &str) -> &str {
    let mut in_quotes = false;
    for (idx, ch) in line.char_indices() {
        match ch {
            '"' => in_quotes = !in_quotes,
            '#' if !in_quotes => return &line[..idx],
            _ => {}
        }
    }
    line
}

fn split_keyword_and_args(line: &str) -> Option<(&str, &str)> {
    let bytes = line.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'=' {
        i += 1;
    }
    if i == 0 {
        return None;
    }
    let keyword = &line[..i];
    let mut j = i;
    while j < bytes.len() && (bytes[j].is_ascii_whitespace() || bytes[j] == b'=') {
        j += 1;
    }
    Some((keyword, &line[j..]))
}

fn tokenize_args(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;

    for ch in raw.chars() {
        match ch {
            '"' => in_quotes = !in_quotes,
            c if c.is_whitespace() && !in_quotes => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn unquote(s: &str) -> String {
    let trimmed = s.trim();
    if trimmed.len() >= 2 && trimmed.starts_with('"') && trimmed.ends_with('"') {
        trimmed[1..trimmed.len() - 1].to_string()
    } else {
        trimmed.to_string()
    }
}

fn expand_include_paths(pattern: &str, ssh_dir: &Path, home_dir: Option<&Path>) -> Vec<PathBuf> {
    let expanded = if let Some(rest) = pattern
        .strip_prefix("~/")
        .or_else(|| pattern.strip_prefix("~\\"))
    {
        if let Some(home) = home_dir {
            home.join(rest)
        } else {
            ssh_dir.join(rest)
        }
    } else {
        let p = Path::new(pattern);
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            ssh_dir.join(p)
        }
    };

    let exp_str = expanded.to_string_lossy();
    if !exp_str.contains('*') && !exp_str.contains('?') {
        return if expanded.is_file() {
            vec![expanded]
        } else {
            Vec::new()
        };
    }

    let Some(parent) = expanded.parent() else {
        return Vec::new();
    };
    let Some(file_pat) = expanded.file_name().and_then(|n| n.to_str()) else {
        return Vec::new();
    };
    let Ok(entries) = fs::read_dir(parent) else {
        return Vec::new();
    };
    let mut matched: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|name| glob_match_path(file_pat, name))
        })
        .collect();
    matched.sort();
    matched
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;

    #[test]
    fn parses_ssh_config_with_includes_and_ignores_wildcards() {
        let tmp = TempDir::new().expect("tempdir");
        let ssh_dir = tmp.path();
        let conf_d = ssh_dir.join("conf.d");
        fs::create_dir_all(&conf_d).expect("mkdir conf.d");

        fs::write(
            conf_d.join("01-orb.conf"),
            r"
Host gpu-box gpu-backup
    HostName 10.20.30.40
    User ubuntu
    Port 2222
    IdentityFile ~/.ssh/id_ed25519
    ForwardAgent yes
",
        )
        .expect("write include");

        fs::write(
            ssh_dir.join("config"),
            r#"
Include conf.d/*.conf

Host prod-api
    HostName=prod.example.com
    User deploy
    ProxyJump bastion
    IdentityFile "~/.ssh/prod key"

Host *.internal !bastion *
    User wildcard_user
"#,
        )
        .expect("write config");

        let hosts = SshConfigParser::parse_file(&ssh_dir.join("config"), ssh_dir);
        assert_eq!(hosts.len(), 3);

        assert_eq!(hosts[0].alias, "gpu-box");
        assert_eq!(hosts[0].hostname.as_deref(), Some("10.20.30.40"));
        assert_eq!(hosts[0].user.as_deref(), Some("ubuntu"));
        assert_eq!(hosts[0].port, Some(2222));
        assert_eq!(hosts[0].forward_agent, Some(true));
        assert_eq!(hosts[0].identity_files, vec!["~/.ssh/id_ed25519"]);

        assert_eq!(hosts[1].alias, "gpu-backup");
        assert_eq!(hosts[1].port, Some(2222));

        assert_eq!(hosts[2].alias, "prod-api");
        assert_eq!(hosts[2].hostname.as_deref(), Some("prod.example.com"));
        assert_eq!(hosts[2].user.as_deref(), Some("deploy"));
        assert_eq!(hosts[2].proxy_jump.as_deref(), Some("bastion"));
        assert_eq!(hosts[2].identity_files, vec!["~/.ssh/prod key"]);

        let cfg = hosts[2].to_remote_host_config();
        assert_eq!(cfg.id, RemoteHostId("ssh-prod-api".to_string()));
        assert_eq!(cfg.ssh_target, "prod-api");
    }

    #[test]
    fn include_cycle_terminates_cleanly() {
        let tmp = TempDir::new().expect("tempdir");
        let a = tmp.path().join("a.conf");
        let b = tmp.path().join("b.conf");
        fs::write(&a, "Include b.conf\nHost alpha\n  HostName 1.1.1.1\n").expect("write a");
        fs::write(&b, "Include a.conf\nHost beta\n  HostName 2.2.2.2\n").expect("write b");

        let hosts = SshConfigParser::parse_file(&a, tmp.path());
        let names: Vec<_> = hosts.iter().map(|h| h.alias.as_str()).collect();
        assert_eq!(names, vec!["beta", "alpha"]);
    }
}
