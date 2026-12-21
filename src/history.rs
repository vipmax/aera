//! Git commit history reader, search, and topological graph layout engine.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

/// Number of graph lane colors in the palette.
pub const GRAPH_PALETTE_SIZE: usize = 8;

/// Default batch size per page of git log commits.
pub const HISTORY_BATCH_SIZE: usize = 150;

const WORKING_CHANGES_COMMIT_IDX: u32 = u32::MAX;

/// Type of Git reference attached to a commit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum GitRefType {
    Head,
    LocalBranch,
    Tag,
    RemoteBranch,
}

impl GitRefType {
    pub const fn is_tag(self) -> bool {
        matches!(self, Self::Tag)
    }
}

/// Represents a Git reference (branch, tag, HEAD) pointing to a commit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitRef {
    pub name: String,
    pub short_name: String,
    pub ref_type: GitRefType,
}

/// Represents a Git commit with its topology and metadata.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitCommit {
    pub hash: String,
    pub short_hash: String,
    pub parent_hashes: Vec<String>,
    pub author_name: String,
    pub author_email: String,
    pub timestamp: i64,
    pub formatted_date: String,
    pub summary: String,
    pub body: String,
    pub refs: Vec<GitRef>,
    pub files_changed: usize,
    pub additions: usize,
    pub deletions: usize,
}

impl GitCommit {
    pub fn is_merge_commit(&self) -> bool {
        self.parent_hashes.len() > 1
    }
}

/// Represents a file modified in a commit, with additions and deletions stats.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommitFileChange {
    pub path: String,
    pub additions: usize,
    pub deletions: usize,
    pub is_binary: bool,
}

impl CommitFileChange {
    pub fn file_name(&self) -> &str {
        self.path
            .rsplit('/')
            .next()
            .filter(|s| !s.is_empty())
            .unwrap_or(&self.path)
    }

    pub fn directory_path(&self) -> &str {
        match self.path.rsplit_once('/') {
            Some((dir, _)) if !dir.is_empty() && dir != "." => dir,
            _ => "",
        }
    }
}

/// A visual connection line or curve between lanes in a graph row (6 bytes).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GraphSegment {
    pub from_lane: u16,
    pub to_lane: u16,
    pub color_index: u8,
    pub is_dashed: bool,
}

/// A vertical track passing straight through a row on a specific lane (4 bytes).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PassThroughTrack {
    pub lane: u16,
    pub color_index: u8,
}

/// Compact, cache-friendly layout for a single row in the Git Graph (28 bytes).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GraphRow {
    pub commit_idx: u32,
    pass_through_start: u32,
    segment_start: u32,
    pass_through_len: u16,
    inbound_len: u16,
    outbound_len: u16,
    pub node_lane: u16,
    pub total_lanes: u16,
    pub node_color_index: u8,
    pub is_working_changes: bool,
    pub is_merge_commit: bool,
}

/// Precomputed graph rows and flat segment arenas, cheaply shareable across UI closures.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GraphLayout {
    pub commits: Arc<[GitCommit]>,
    pub rows: Box<[GraphRow]>,
    pass_through_tracks: Box<[PassThroughTrack]>,
    segments: Box<[GraphSegment]>,
}

impl GraphLayout {
    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    pub fn commit_for_row(&self, row: &GraphRow) -> Option<&GitCommit> {
        if row.is_working_changes {
            None
        } else {
            self.commits.get(row.commit_idx as usize)
        }
    }

    pub fn pass_through_tracks(&self, row: &GraphRow) -> &[PassThroughTrack] {
        let start = row.pass_through_start as usize;
        let end = start + row.pass_through_len as usize;
        self.pass_through_tracks.get(start..end).unwrap_or(&[])
    }

    pub fn inbound_segments(&self, row: &GraphRow) -> &[GraphSegment] {
        let start = row.segment_start as usize;
        let end = start + row.inbound_len as usize;
        self.segments.get(start..end).unwrap_or(&[])
    }

    pub fn outbound_segments(&self, row: &GraphRow) -> &[GraphSegment] {
        let start = row.segment_start as usize + row.inbound_len as usize;
        let end = start + row.outbound_len as usize;
        self.segments.get(start..end).unwrap_or(&[])
    }
}

fn lane_u16(lane: usize) -> u16 {
    u16::try_from(lane).unwrap_or(u16::MAX)
}

fn lane_color(lane: usize) -> u8 {
    u8::try_from(lane % GRAPH_PALETTE_SIZE).unwrap_or(0)
}

/// Generates graph rows with node positions, pass-through lines, and curves.
pub fn build_graph_layout(commits: Arc<[GitCommit]>, include_working_changes: bool) -> GraphLayout {
    if commits.is_empty() && !include_working_changes {
        return GraphLayout::default();
    }

    let mut rows = Vec::with_capacity(commits.len() + usize::from(include_working_changes));
    let mut all_pass_through = Vec::with_capacity(commits.len() * 2);
    let mut all_segments = Vec::with_capacity(commits.len() * 2);

    let mut hash_to_idx: HashMap<&str, u32> = HashMap::with_capacity(commits.len());
    for (idx, commit) in commits.iter().enumerate() {
        let idx_u32 = u32::try_from(idx).unwrap_or(u32::MAX);
        hash_to_idx.entry(commit.hash.as_str()).or_insert(idx_u32);
    }

    let mut seen = vec![false; commits.len()];
    let mut lanes: Vec<Option<u32>> = Vec::new();
    let mut matching_lanes: Vec<usize> = Vec::new();
    let mut reachable_parents: Vec<u32> = Vec::new();

    // 1. Optional Working Changes top node (connected via dashed line to HEAD commit)
    if include_working_changes {
        if !commits.is_empty() {
            lanes.push(Some(0));
        }

        let seg_start = u32::try_from(all_segments.len()).unwrap_or(u32::MAX);
        all_segments.push(GraphSegment {
            from_lane: 0,
            to_lane: 0,
            color_index: 0,
            is_dashed: true,
        });

        rows.push(GraphRow {
            commit_idx: WORKING_CHANGES_COMMIT_IDX,
            pass_through_start: 0,
            segment_start: seg_start,
            pass_through_len: 0,
            inbound_len: 0,
            outbound_len: 1,
            node_lane: 0,
            total_lanes: 1,
            node_color_index: 0,
            is_working_changes: true,
            is_merge_commit: false,
        });
    }

    // 2. Process all commits in topological order
    for (commit_idx, commit) in commits.iter().enumerate() {
        let commit_u32 = u32::try_from(commit_idx).unwrap_or(u32::MAX);
        if let Some(&mapped_idx) = hash_to_idx.get(commit.hash.as_str()) {
            seen[mapped_idx as usize] = true;
        }

        matching_lanes.clear();
        for (idx, expected) in lanes.iter().enumerate() {
            if *expected == Some(commit_u32) {
                matching_lanes.push(idx);
            }
        }

        let node_lane = if let Some(&primary) = matching_lanes.first() {
            primary
        } else if let Some(free_idx) = lanes.iter().position(Option::is_none) {
            lanes[free_idx] = Some(commit_u32);
            free_idx
        } else {
            lanes.push(Some(commit_u32));
            lanes.len() - 1
        };

        let node_lane_u16 = lane_u16(node_lane);
        let node_color = lane_color(node_lane);
        let seg_start_usize = all_segments.len();
        let seg_start = u32::try_from(seg_start_usize).unwrap_or(u32::MAX);

        // Inbound segments: incoming line from previous row
        let is_first_commit_under_working_changes = include_working_changes && rows.len() == 1;
        if matching_lanes.first().copied() == Some(node_lane)
            || is_first_commit_under_working_changes
        {
            all_segments.push(GraphSegment {
                from_lane: node_lane_u16,
                to_lane: node_lane_u16,
                color_index: node_color,
                is_dashed: is_first_commit_under_working_changes,
            });
        }

        for &other_lane in &matching_lanes {
            if other_lane != node_lane {
                all_segments.push(GraphSegment {
                    from_lane: lane_u16(other_lane),
                    to_lane: node_lane_u16,
                    color_index: lane_color(other_lane),
                    is_dashed: false,
                });
                lanes[other_lane] = None;
            }
        }
        let inbound_len = u16::try_from(all_segments.len() - seg_start_usize).unwrap_or(u16::MAX);

        // Pass-through tracks: active lanes not belonging to this commit (already sorted by lane)
        let pass_start_usize = all_pass_through.len();
        let pass_start = u32::try_from(pass_start_usize).unwrap_or(u32::MAX);
        for (idx, expected) in lanes.iter().enumerate() {
            if idx != node_lane && expected.is_some() {
                all_pass_through.push(PassThroughTrack {
                    lane: lane_u16(idx),
                    color_index: lane_color(idx),
                });
            }
        }
        let pass_through_len =
            u16::try_from(all_pass_through.len() - pass_start_usize).unwrap_or(u16::MAX);

        // Outbound segments: connecting this commit down to its reachable parent(s)
        let outbound_start_usize = all_segments.len();
        reachable_parents.clear();
        for p in &commit.parent_hashes {
            if let Some(&p_idx) = hash_to_idx.get(p.as_str())
                && !seen[p_idx as usize]
            {
                reachable_parents.push(p_idx);
            }
        }
        let is_merge = commit.is_merge_commit();

        if reachable_parents.is_empty() {
            lanes[node_lane] = None;
        } else if reachable_parents.len() == 1 {
            let p0 = reachable_parents[0];
            if let Some(existing_parent_lane) = lanes.iter().position(|e| *e == Some(p0)) {
                match existing_parent_lane.cmp(&node_lane) {
                    std::cmp::Ordering::Less => {
                        all_segments.push(GraphSegment {
                            from_lane: node_lane_u16,
                            to_lane: lane_u16(existing_parent_lane),
                            color_index: node_color,
                            is_dashed: false,
                        });
                        lanes[node_lane] = None;
                    }
                    std::cmp::Ordering::Equal => {
                        all_segments.push(GraphSegment {
                            from_lane: node_lane_u16,
                            to_lane: node_lane_u16,
                            color_index: node_color,
                            is_dashed: false,
                        });
                    }
                    std::cmp::Ordering::Greater => {
                        lanes[node_lane] = Some(p0);
                        all_segments.push(GraphSegment {
                            from_lane: node_lane_u16,
                            to_lane: node_lane_u16,
                            color_index: node_color,
                            is_dashed: false,
                        });
                    }
                }
            } else {
                lanes[node_lane] = Some(p0);
                all_segments.push(GraphSegment {
                    from_lane: node_lane_u16,
                    to_lane: node_lane_u16,
                    color_index: node_color,
                    is_dashed: false,
                });
            }
        } else {
            let p0 = reachable_parents[0];
            lanes[node_lane] = Some(p0);
            all_segments.push(GraphSegment {
                from_lane: node_lane_u16,
                to_lane: node_lane_u16,
                color_index: node_color,
                is_dashed: false,
            });

            for &pi in &reachable_parents[1..] {
                if let Some(existing_parent_lane) = lanes.iter().position(|e| *e == Some(pi)) {
                    all_segments.push(GraphSegment {
                        from_lane: node_lane_u16,
                        to_lane: lane_u16(existing_parent_lane),
                        color_index: lane_color(existing_parent_lane),
                        is_dashed: false,
                    });
                } else {
                    let branch_lane = if let Some(free_idx) = lanes.iter().position(Option::is_none)
                    {
                        lanes[free_idx] = Some(pi);
                        free_idx
                    } else {
                        lanes.push(Some(pi));
                        lanes.len() - 1
                    };
                    all_segments.push(GraphSegment {
                        from_lane: node_lane_u16,
                        to_lane: lane_u16(branch_lane),
                        color_index: lane_color(branch_lane),
                        is_dashed: false,
                    });
                }
            }
        }
        let outbound_len =
            u16::try_from(all_segments.len() - outbound_start_usize).unwrap_or(u16::MAX);

        // Compact trailing None lanes
        while matches!(lanes.last(), Some(None)) {
            lanes.pop();
        }

        let mut max_active_lane = node_lane_u16;
        for s in &all_segments[seg_start_usize..] {
            max_active_lane = max_active_lane.max(s.from_lane).max(s.to_lane);
        }
        for t in &all_pass_through[pass_start_usize..] {
            max_active_lane = max_active_lane.max(t.lane);
        }

        rows.push(GraphRow {
            commit_idx: commit_u32,
            pass_through_start: pass_start,
            segment_start: seg_start,
            pass_through_len,
            inbound_len,
            outbound_len,
            node_lane: node_lane_u16,
            total_lanes: max_active_lane.saturating_add(1).max(1),
            node_color_index: node_color,
            is_working_changes: false,
            is_merge_commit: is_merge,
        });
    }

    GraphLayout {
        commits,
        rows: rows.into_boxed_slice(),
        pass_through_tracks: all_pass_through.into_boxed_slice(),
        segments: all_segments.into_boxed_slice(),
    }
}

const LOG_FORMAT: &str = "--format=%x1e%H%x1f%h%x1f%P%x1f%an%x1f%ae%x1f%at%x1f%ad%x1f%s%x1f%b%x1f";
// Standard ISO C89 strftime specifiers only (`%-d` / `%e` fail in Windows CRT strftime).
const DATE_FORMAT: &str = "--date=format:%Y-%m-%d %H:%M";
const MONTH_NAMES: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// Reads Git commits with topology and metadata from `repo_root`.
pub fn read_commits(repo_root: &Path, limit: usize, skip: usize) -> Vec<GitCommit> {
    let refs_by_hash = fetch_refs_by_commit_hash(repo_root);
    let limit_str = limit.to_string();
    let skip_str = skip.to_string();

    let output = crate::git::git_command()
        .args([
            "log",
            "-n",
            &limit_str,
            "--skip",
            &skip_str,
            "--shortstat",
            DATE_FORMAT,
            LOG_FORMAT,
        ])
        .current_dir(repo_root)
        .output();

    let Ok(out) = output else {
        return Vec::new();
    };
    if !out.status.success() || out.stdout.is_empty() {
        return Vec::new();
    }
    parse_log_bytes(&out.stdout, &refs_by_hash)
}

/// Reads a single Git commit by hash or ref.
pub fn read_single_commit(
    repo_root: &Path,
    hash: &str,
    include_shortstat: bool,
) -> Option<GitCommit> {
    if hash.trim().is_empty() {
        return None;
    }
    let refs_by_hash = fetch_refs_by_commit_hash(repo_root);
    let mut args = vec!["log", "-n", "1", DATE_FORMAT, LOG_FORMAT];
    if include_shortstat {
        args.push("--shortstat");
    }
    args.push(hash);

    let out = crate::git::git_command()
        .args(args)
        .current_dir(repo_root)
        .output()
        .ok()?;
    if !out.status.success() || out.stdout.is_empty() {
        return None;
    }
    parse_log_bytes(&out.stdout, &refs_by_hash)
        .into_iter()
        .next()
}

/// Fast search of Git commits across history by commit message.
pub fn search_commits_git(repo_root: &Path, query: &str, limit: usize) -> Vec<GitCommit> {
    if query.trim().is_empty() {
        return Vec::new();
    }
    let refs_by_hash = fetch_refs_by_commit_hash(repo_root);
    let limit_str = limit.to_string();
    let grep_arg = format!("--grep={query}");

    let output = crate::git::git_command()
        .args([
            "log",
            "-n",
            &limit_str,
            &grep_arg,
            "-i",
            "--shortstat",
            DATE_FORMAT,
            LOG_FORMAT,
        ])
        .current_dir(repo_root)
        .output();

    let Ok(out) = output else {
        return Vec::new();
    };
    if !out.status.success() || out.stdout.is_empty() {
        return Vec::new();
    }
    parse_log_bytes(&out.stdout, &refs_by_hash)
}

pub(crate) fn contains_ignore_ascii_case(haystack: &str, needle: &[u8]) -> bool {
    if needle.is_empty() {
        return true;
    }
    haystack
        .as_bytes()
        .windows(needle.len())
        .any(|w| w.eq_ignore_ascii_case(needle))
}

/// Computes filtered [`GraphLayout`] for a search query, optionally falling back to git lookup.
pub fn calculate_graph_rows_with_search(
    commits: Arc<[GitCommit]>,
    query: &str,
    repo_root: Option<&Path>,
) -> GraphLayout {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return build_graph_layout(commits, true);
    }

    // Clean query in case user pasted a GitHub commit URL
    let clean_query = trimmed
        .rsplit_once("/commit/")
        .map_or(trimmed, |(_, tail)| {
            tail.split(['/', '?', '#'])
                .next()
                .filter(|s| !s.is_empty())
                .unwrap_or(trimmed)
        });

    let needle = clean_query.as_bytes();
    let mut filtered: Vec<GitCommit> = commits
        .iter()
        .filter(|commit| {
            contains_ignore_ascii_case(&commit.summary, needle)
                || contains_ignore_ascii_case(&commit.author_name, needle)
                || contains_ignore_ascii_case(&commit.short_hash, needle)
                || contains_ignore_ascii_case(&commit.hash, needle)
        })
        .cloned()
        .collect();

    if let Some(dir) = repo_root {
        if clean_query.len() >= 6 {
            let is_hex = clean_query.chars().all(|c| c.is_ascii_hexdigit());
            if is_hex {
                if let Some(single) = read_single_commit(dir, clean_query, true)
                    && !filtered.iter().any(|c| c.hash == single.hash)
                {
                    filtered.insert(0, single);
                }
            } else if filtered.is_empty() {
                if let Some(single) = read_single_commit(dir, clean_query, true) {
                    filtered = vec![single];
                } else {
                    for res in search_commits_git(dir, clean_query, 30) {
                        if !filtered.iter().any(|c| c.hash == res.hash) {
                            filtered.push(res);
                        }
                    }
                }
            }
        } else if filtered.is_empty() && clean_query.len() >= 3 {
            filtered = search_commits_git(dir, clean_query, 30);
        }
    }

    build_graph_layout(Arc::from(filtered), false)
}

/// Reads the list of files changed in a commit with additions and deletions stats.
pub fn read_commit_files(repo_root: &Path, hash: &str) -> Vec<CommitFileChange> {
    if hash.trim().is_empty() {
        return Vec::new();
    }
    let output = crate::git::git_command()
        .args([
            "diff-tree",
            "--no-commit-id",
            "-r",
            "--numstat",
            "--root",
            "-m",
            "--first-parent",
            hash,
        ])
        .current_dir(repo_root)
        .output();

    let Ok(out) = output else {
        return Vec::new();
    };
    if !out.status.success() || out.stdout.is_empty() {
        return Vec::new();
    }

    parse_commit_files_numstat(&String::from_utf8_lossy(&out.stdout))
}

pub fn parse_commit_files_numstat(text: &str) -> Vec<CommitFileChange> {
    let mut results = Vec::new();
    for line in text.lines() {
        let mut parts = line.splitn(3, '\t');
        let Some(adds_str) = parts.next() else {
            continue;
        };
        let Some(dels_str) = parts.next() else {
            continue;
        };
        let Some(file_path) = parts.next() else {
            continue;
        };
        let is_binary = adds_str == "-" && dels_str == "-";
        let additions = adds_str.trim().parse::<usize>().unwrap_or(0);
        let deletions = dels_str.trim().parse::<usize>().unwrap_or(0);
        results.push(CommitFileChange {
            path: file_path.to_string(),
            additions,
            deletions,
            is_binary,
        });
    }
    results
}

/// Fetches all branch and tag references grouped by commit hash.
pub fn fetch_refs_by_commit_hash(repo_root: &Path) -> HashMap<String, Vec<GitRef>> {
    let mut result: HashMap<String, Vec<GitRef>> = HashMap::new();

    let current_head_ref = crate::git::git_command()
        .args(["symbolic-ref", "--short", "HEAD"])
        .current_dir(repo_root)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty());

    let output = crate::git::git_command()
        .args([
            "for-each-ref",
            "--format=%(objectname)%x1f%(refname:short)%x1f%(refname)",
            "refs/heads/",
            "refs/remotes/",
            "refs/tags/",
        ])
        .current_dir(repo_root)
        .output();

    let Ok(out) = output else {
        return result;
    };
    if !out.status.success() || out.stdout.is_empty() {
        return result;
    }

    let text = String::from_utf8_lossy(&out.stdout);
    for line in text.lines() {
        let mut parts = line.splitn(3, '\x1f');
        let Some(hash) = parts.next().map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        let Some(short_name) = parts.next().map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        let Some(full_name) = parts.next().map(str::trim) else {
            continue;
        };
        // Skip symbolic HEAD pointer like origin/HEAD
        if full_name.ends_with("/HEAD") {
            continue;
        }

        let ref_type = if full_name.starts_with("refs/tags/") {
            GitRefType::Tag
        } else if full_name.starts_with("refs/remotes/") {
            GitRefType::RemoteBranch
        } else if current_head_ref.as_deref() == Some(short_name) {
            GitRefType::Head
        } else {
            GitRefType::LocalBranch
        };

        result.entry(hash.to_string()).or_default().push(GitRef {
            name: full_name.to_string(),
            short_name: short_name.to_string(),
            ref_type,
        });
    }

    for refs in result.values_mut() {
        refs.sort_by_key(|r| r.ref_type);
    }

    result
}

/// Parses raw `git log` bytes formatted with `0x1e` record separator and `0x1f` field separator.
pub fn parse_log_bytes(data: &[u8], refs_by_hash: &HashMap<String, Vec<GitRef>>) -> Vec<GitCommit> {
    let mut commits = Vec::new();
    for record in data.split(|&b| b == 0x1e) {
        if record.is_empty() {
            continue;
        }
        if let Some(commit) = parse_commit_record(record, refs_by_hash) {
            commits.push(commit);
        }
    }
    commits
}

fn parse_commit_record(
    record: &[u8],
    refs_by_hash: &HashMap<String, Vec<GitRef>>,
) -> Option<GitCommit> {
    let mut parts = record.split(|&b| b == 0x1f);

    // Expected fields:
    // 0: hash, 1: shortHash, 2: parentHashes, 3: authorName, 4: authorEmail,
    // 5: timestamp, 6: formattedDate, 7: summary, 8: body, 9: shortstat
    let hash_bytes = parts.next()?;
    let short_hash_bytes = parts.next()?;
    let parents_bytes = parts.next()?;
    let author_name_bytes = parts.next()?;
    let author_email_bytes = parts.next()?;
    let timestamp_bytes = parts.next()?;
    let formatted_date_bytes = parts.next()?;
    let summary_bytes = parts.next()?;
    let body_bytes = parts.next();
    let shortstat_bytes = parts.next();

    let hash_cow = String::from_utf8_lossy(hash_bytes);
    let hash = hash_cow.trim().to_owned();
    if hash.is_empty() {
        return None;
    }

    let short_hash_cow = String::from_utf8_lossy(short_hash_bytes);
    let short_hash_raw = short_hash_cow.trim();
    let short_hash = if short_hash_raw.is_empty() {
        hash.chars().take(7).collect()
    } else {
        short_hash_raw.to_owned()
    };

    let parent_hashes: Vec<String> = String::from_utf8_lossy(parents_bytes)
        .split_whitespace()
        .map(ToOwned::to_owned)
        .collect();

    let author_name = String::from_utf8_lossy(author_name_bytes).into_owned();
    let author_email = String::from_utf8_lossy(author_email_bytes).into_owned();
    let timestamp = String::from_utf8_lossy(timestamp_bytes)
        .trim()
        .parse::<i64>()
        .unwrap_or(0);
    let formatted_date = format_git_date(String::from_utf8_lossy(formatted_date_bytes).trim());

    let summary_cow = String::from_utf8_lossy(summary_bytes);
    let summary_raw = summary_cow.trim_end_matches(['\r', '\n']);
    let summary = if summary_raw.is_empty() {
        "(no commit message)".to_string()
    } else {
        summary_raw.to_owned()
    };

    let body = body_bytes.map_or_else(String::new, |bytes| {
        let cow = String::from_utf8_lossy(bytes);
        let trimmed = cow.trim_matches(['\r', '\n']);
        if trimmed.is_empty() {
            String::new()
        } else {
            trimmed.to_owned()
        }
    });

    let (files_changed, additions, deletions) = shortstat_bytes.map_or((0, 0, 0), |bytes| {
        parse_shortstat(&String::from_utf8_lossy(bytes))
    });

    let refs = refs_by_hash.get(hash.as_str()).cloned().unwrap_or_default();

    Some(GitCommit {
        hash,
        short_hash,
        parent_hashes,
        author_name,
        author_email,
        timestamp,
        formatted_date,
        summary,
        body,
        refs,
        files_changed,
        additions,
        deletions,
    })
}

/// Formats a portable `"YYYY-MM-DD HH:MM"` date from `git log` into `"d MMM yyyy, HH:mm"`.
/// Falls back to `raw` unchanged if it does not match the ISO pattern.
fn format_git_date(raw: &str) -> String {
    let Some((date_part, time_part)) = raw.split_once(' ') else {
        return raw.to_owned();
    };
    let mut parts = date_part.split('-');
    let (Some(year), Some(month_str), Some(day_str), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return raw.to_owned();
    };
    let Ok(month_idx) = month_str.parse::<usize>() else {
        return raw.to_owned();
    };
    let Some(&month_name) = month_idx.checked_sub(1).and_then(|i| MONTH_NAMES.get(i)) else {
        return raw.to_owned();
    };
    let Ok(day) = day_str.parse::<u8>() else {
        return raw.to_owned();
    };
    if !(1..=31).contains(&day) || year.len() != 4 || !year.bytes().all(|b| b.is_ascii_digit()) {
        return raw.to_owned();
    }
    format!("{day} {month_name} {year}, {time_part}")
}

fn parse_shortstat(text: &str) -> (usize, usize, usize) {
    let mut files = 0usize;
    let mut adds = 0usize;
    let mut dels = 0usize;

    for part in text.split(',') {
        let trimmed = part.trim();
        if trimmed.contains("file") {
            if let Some(num) = trimmed
                .split_whitespace()
                .next()
                .and_then(|s| s.parse().ok())
            {
                files = num;
            }
        } else if trimmed.contains("insertion") {
            if let Some(num) = trimmed
                .split_whitespace()
                .next()
                .and_then(|s| s.parse().ok())
            {
                adds = num;
            }
        } else if trimmed.contains("deletion")
            && let Some(num) = trimmed
                .split_whitespace()
                .next()
                .and_then(|s| s.parse().ok())
        {
            dels = num;
        }
    }

    (files, adds, dels)
}

/// Current Unix epoch seconds.
pub fn now_unix_seconds() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

/// Formats relative age like `"just now"`, `"5m ago"`, `"3h ago"`, `"4d ago"`, or `"MMM d, yyyy"`.
pub fn format_relative_date(timestamp: i64, formatted_date: &str, now_secs: i64) -> String {
    let seconds = now_secs.saturating_sub(timestamp);
    if seconds < 60 {
        "just now".to_string()
    } else if seconds < 3600 {
        let mins = (seconds / 60).max(1);
        format!("{mins}m ago")
    } else if seconds < 86_400 {
        let hours = seconds / 3600;
        format!("{hours}h ago")
    } else if seconds < 86_400 * 30 {
        let days = seconds / 86_400;
        format!("{days}d ago")
    } else {
        short_calendar_date(formatted_date)
    }
}

/// Formats `"d MMM yyyy, HH:mm (rel)"` for the Commit Details popover.
pub fn format_popover_date(timestamp: i64, formatted_date: &str, now_secs: i64) -> String {
    let seconds = now_secs.saturating_sub(timestamp);
    let rel = if seconds < 60 {
        "just now".to_string()
    } else if seconds < 3600 {
        let mins = (seconds / 60).max(1);
        format!("{mins}m ago")
    } else if seconds < 86_400 {
        let hours = seconds / 3600;
        format!("{hours}h ago")
    } else {
        let days = seconds / 86_400;
        format!("{days}d ago")
    };
    if formatted_date.is_empty() {
        rel
    } else {
        format!("{formatted_date} ({rel})")
    }
}

/// Converts `"23 Nov 2026, 16:33"` -> `"Nov 23, 2026"`.
fn short_calendar_date(formatted_date: &str) -> String {
    let date_part = formatted_date.split(',').next().map_or("", str::trim);
    let mut parts = date_part.split_whitespace();
    if let (Some(day), Some(month), Some(year)) = (parts.next(), parts.next(), parts.next()) {
        format!("{month} {day}, {year}")
    } else {
        formatted_date.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_commit(hash: &str, parents: &[&str], summary: &str) -> GitCommit {
        GitCommit {
            hash: hash.to_string(),
            short_hash: hash.chars().take(7).collect(),
            parent_hashes: parents.iter().map(|s| (*s).to_string()).collect(),
            author_name: "vipmax".to_string(),
            author_email: "vipmax@example.com".to_string(),
            timestamp: 1_700_000_000,
            formatted_date: "14 Nov 2023, 22:13".to_string(),
            summary: summary.to_string(),
            body: String::new(),
            refs: Vec::new(),
            files_changed: 3,
            additions: 10,
            deletions: 2,
        }
    }

    #[test]
    fn graph_types_fit_compact_cache_budget() {
        assert!(std::mem::size_of::<GraphSegment>() <= 8);
        assert!(std::mem::size_of::<PassThroughTrack>() <= 4);
        assert!(std::mem::size_of::<GraphRow>() <= 32);
    }

    #[test]
    fn parses_git_log_records_with_shortstat_and_body() {
        let raw = b"\x1eaaaaaaa1111111\x1faaaaaaa\x1fbbbbbbb1111111\x1fMax\x1fmax@test.dev\x1f1700000000\x1f14 Nov 2023, 22:13\x1ffeat: add history\x1fDetailed body\nline 2\x1f\n 6 files changed, 1597 insertions(+), 75 deletions(-)\n\x1ebbbbbbb1111111\x1fbbbbbbb\x1f\x1fMax\x1fmax@test.dev\x1f1699900000\x1f13 Nov 2023, 18:26\x1finitial commit\x1f\x1f\n 1 file changed, 10 insertions(+)\n";
        let mut refs = HashMap::new();
        refs.insert(
            "aaaaaaa1111111".to_string(),
            vec![GitRef {
                name: "refs/heads/main".to_string(),
                short_name: "main".to_string(),
                ref_type: GitRefType::Head,
            }],
        );

        let commits = parse_log_bytes(raw, &refs);
        assert_eq!(commits.len(), 2);
        assert_eq!(commits[0].short_hash, "aaaaaaa");
        assert_eq!(commits[0].summary, "feat: add history");
        assert_eq!(commits[0].body, "Detailed body\nline 2");
        assert_eq!(commits[0].files_changed, 6);
        assert_eq!(commits[0].additions, 1597);
        assert_eq!(commits[0].deletions, 75);
        assert_eq!(commits[0].refs.len(), 1);
        assert_eq!(commits[0].refs[0].ref_type, GitRefType::Head);

        assert_eq!(commits[1].parent_hashes.len(), 0);
        assert_eq!(commits[1].files_changed, 1);
        assert_eq!(commits[1].additions, 10);
        assert_eq!(commits[1].deletions, 0);
    }

    #[test]
    fn graph_layout_places_working_changes_and_linear_commits() {
        let commits: Arc<[GitCommit]> = Arc::from(vec![
            make_commit("c3", &["c2"], "third"),
            make_commit("c2", &["c1"], "second"),
            make_commit("c1", &[], "first"),
        ]);
        let layout = build_graph_layout(commits, true);
        assert_eq!(layout.len(), 4);

        assert!(layout.rows[0].is_working_changes);
        assert_eq!(layout.rows[0].node_lane, 0);
        assert_eq!(layout.outbound_segments(&layout.rows[0]).len(), 1);
        assert!(layout.outbound_segments(&layout.rows[0])[0].is_dashed);

        assert_eq!(
            layout
                .commit_for_row(&layout.rows[1])
                .map(|c| c.hash.as_str()),
            Some("c3")
        );
        assert_eq!(layout.rows[1].node_lane, 0);
        assert!(layout.inbound_segments(&layout.rows[1])[0].is_dashed);
        assert!(!layout.outbound_segments(&layout.rows[1])[0].is_dashed);

        assert_eq!(
            layout
                .commit_for_row(&layout.rows[3])
                .map(|c| c.hash.as_str()),
            Some("c1")
        );
        assert_eq!(layout.outbound_segments(&layout.rows[3]), &[]);
    }

    #[test]
    fn graph_layout_handles_branch_and_merge() {
        // c4 (merge c3, c2) -> c3 -> c1; c2 -> c1
        let commits: Arc<[GitCommit]> = Arc::from(vec![
            make_commit("c4", &["c3", "c2"], "merge"),
            make_commit("c3", &["c1"], "main"),
            make_commit("c2", &["c1"], "side"),
            make_commit("c1", &[], "root"),
        ]);
        let layout = build_graph_layout(commits, false);
        assert_eq!(layout.len(), 4);

        // Merge commit sits on lane 0 and spawns lane 1 for c2
        assert!(layout.rows[0].is_merge_commit);
        assert_eq!(layout.rows[0].node_lane, 0);
        let out0 = layout.outbound_segments(&layout.rows[0]);
        assert_eq!(out0.len(), 2);
        assert_eq!(out0[1].to_lane, 1);

        // c3 on lane 0 has pass-through track on lane 1
        assert_eq!(layout.rows[1].node_lane, 0);
        let pt1 = layout.pass_through_tracks(&layout.rows[1]);
        assert_eq!(pt1.len(), 1);
        assert_eq!(pt1[0].lane, 1);

        // c2 on lane 1 curves back to lane 0 where c1 is expected
        assert_eq!(layout.rows[2].node_lane, 1);
        let out2 = layout.outbound_segments(&layout.rows[2]);
        assert_eq!(out2.len(), 1);
        assert_eq!(out2[0].from_lane, 1);
        assert_eq!(out2[0].to_lane, 0);

        // c1 on lane 0
        assert_eq!(layout.rows[3].node_lane, 0);
    }

    #[test]
    fn formats_relative_dates() {
        let now = 1_700_000_000;
        assert_eq!(format_relative_date(now - 20, "x", now), "just now");
        assert_eq!(format_relative_date(now - 300, "x", now), "5m ago");
        assert_eq!(format_relative_date(now - 7200, "x", now), "2h ago");
        assert_eq!(format_relative_date(now - 86_400 * 4, "x", now), "4d ago");
        assert_eq!(
            format_relative_date(now - 86_400 * 45, "23 Nov 2026, 16:33", now),
            "Nov 23, 2026"
        );
    }

    #[test]
    fn parses_numstat_files() {
        let raw = "12\t3\tsrc/app.rs\n-\t-\tassets/logo.png\n";
        let files = parse_commit_files_numstat(raw);
        assert_eq!(files.len(), 2);
        assert_eq!(files[0].file_name(), "app.rs");
        assert_eq!(files[0].directory_path(), "src");
        assert_eq!(files[0].additions, 12);
        assert_eq!(files[0].deletions, 3);
        assert!(!files[0].is_binary);
        assert!(files[1].is_binary);
    }

    #[test]
    fn search_matches_ascii_case_insensitively_and_handles_edge_cases() {
        assert!(contains_ignore_ascii_case("Hello World", b""));
        assert!(contains_ignore_ascii_case("Hello World", b"world"));
        assert!(contains_ignore_ascii_case("Hello World", b"HELLO"));
        assert!(!contains_ignore_ascii_case("Hi", b"longer-needle"));
        assert!(contains_ignore_ascii_case("фикс: Refactor UI", b"refactor"));
        assert!(contains_ignore_ascii_case(
            "фикс: Refactor UI",
            "фикс".as_bytes()
        ));

        let commits: Arc<[GitCommit]> = Arc::from(vec![
            make_commit("abcdef1234567", &["1111111"], "Fix Graph Layout"),
            make_commit("1111111222222", &[], "начальный коммит"),
        ]);

        let filtered = calculate_graph_rows_with_search(Arc::clone(&commits), "graph", None);
        assert_eq!(filtered.len(), 1);
        assert_eq!(
            filtered
                .commit_for_row(&filtered.rows[0])
                .map(|c| c.hash.as_str()),
            Some("abcdef1234567")
        );

        let by_hash = calculate_graph_rows_with_search(Arc::clone(&commits), "ABCDEF1", None);
        assert_eq!(by_hash.len(), 1);

        let by_utf8 = calculate_graph_rows_with_search(Arc::clone(&commits), "коммит", None);
        assert_eq!(by_utf8.len(), 1);
        assert_eq!(
            by_utf8
                .commit_for_row(&by_utf8.rows[0])
                .map(|c| c.hash.as_str()),
            Some("1111111222222")
        );

        let no_match =
            calculate_graph_rows_with_search(commits, "nonexistent-very-long-query", None);
        assert!(no_match.is_empty());
    }

    #[test]
    fn formats_iso_git_dates_without_leading_zero() {
        assert_eq!(format_git_date("2026-01-05 09:05"), "5 Jan 2026, 09:05");
        assert_eq!(format_git_date("2023-11-14 22:13"), "14 Nov 2023, 22:13");
        assert_eq!(format_git_date("2026-12-31 00:00"), "31 Dec 2026, 00:00");
        assert_eq!(format_git_date("14 Nov 2023, 22:13"), "14 Nov 2023, 22:13");
        assert_eq!(format_git_date(""), "");
        assert!(!DATE_FORMAT.contains("%-"));
        assert!(!DATE_FORMAT.contains("%e"));
    }

    #[test]
    fn read_commits_works_on_real_git_repo() {
        let unique = format!(
            "aera-history-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        );
        let dir = std::env::temp_dir().join(unique);
        assert!(std::fs::create_dir_all(&dir).is_ok());

        let run_git = |args: &[&str]| {
            let status = crate::git::git_command()
                .args(args)
                .env("GIT_AUTHOR_NAME", "Test User")
                .env("GIT_AUTHOR_EMAIL", "test@example.com")
                .env("GIT_COMMITTER_NAME", "Test User")
                .env("GIT_COMMITTER_EMAIL", "test@example.com")
                .env("GIT_AUTHOR_DATE", "2026-01-05T09:05:00+00:00")
                .env("GIT_COMMITTER_DATE", "2026-01-05T09:05:00+00:00")
                .current_dir(&dir)
                .status();
            assert!(status.is_ok_and(|s| s.success()), "git {args:?} failed");
        };

        run_git(&["init", "-q"]);
        assert!(std::fs::write(dir.join("hello.txt"), "hello\n").is_ok());
        run_git(&["add", "hello.txt"]);
        run_git(&["commit", "-q", "-m", "initial commit"]);

        let commits = read_commits(&dir, 10, 0);
        assert_eq!(commits.len(), 1);
        assert_eq!(commits[0].summary, "initial commit");
        assert_eq!(commits[0].formatted_date, "5 Jan 2026, 09:05");

        let single = read_single_commit(&dir, &commits[0].hash, true);
        assert_eq!(
            single.as_ref().map(|c| c.hash.as_str()),
            Some(commits[0].hash.as_str())
        );

        let found = search_commits_git(&dir, "initial", 10);
        assert_eq!(found.len(), 1);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
