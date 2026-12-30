use super::{
    ChatBlockItem, ContentBlock, ToolBadge, ToolCallContent, ToolCallLocation,
    ToolCallUpdateFields, ToolDiff, ToolKind, ToolStatus,
};

const SEARCH_QUERY_KEYS: &[&str] = &[
    "query",
    "Query",
    "search_query",
    "searchQuery",
    "SearchQuery",
    "q",
    "queries",
    "Queries",
    "search_queries",
    "searchQueries",
    "webSearchQueries",
    "pattern",
    "Pattern",
    "searchTerm",
    "search_term",
    "term",
    "Term",
    "keywords",
    "keyword",
    "glob",
    "Glob",
    "file_pattern",
    "filePattern",
    "regex",
    "url",
    "Url",
    "URL",
];

const DESC_KEYS: &[&str] = &[
    "toolSummary",
    "summary",
    "description",
    "Description",
    "Instruction",
    "instruction",
    "toolAction",
    "title",
    "label",
    "prompt",
];

const NESTED_PAYLOAD_KEYS: &[&str] = &[
    "action",
    "arguments",
    "args",
    "input",
    "params",
    "parameters",
    "payload",
    "search",
    "web_search",
    "result",
    "data",
    "output",
    "response",
    "metadata",
    "groundingMetadata",
];

const EXPLICIT_PATH_KEYS: &[&str] = &[
    "path",
    "Path",
    "file_path",
    "filePath",
    "FilePath",
    "TargetFile",
    "target_file",
    "target_path",
    "file",
    "File",
    "AbsolutePath",
    "absolute_path",
    "filename",
    "fileName",
    "Filename",
    "FileName",
    "uri",
    "Uri",
    "URI",
    "directory_path",
    "directoryPath",
    "directory",
    "dir",
    "SearchDirectory",
    "search_directory",
    "searchDirectory",
    "SearchPath",
    "search_path",
    "searchPath",
];

const FILE_PATH_KEYS: &[&str] = &[
    "path",
    "Path",
    "file_path",
    "filePath",
    "FilePath",
    "TargetFile",
    "target_file",
    "target_path",
    "file",
    "File",
    "AbsolutePath",
    "absolute_path",
    "filename",
    "fileName",
    "Filename",
    "FileName",
    "uri",
    "Uri",
    "URI",
];

const ALL_PATH_KEYS: &[&str] = &[
    "path",
    "Path",
    "file_path",
    "filePath",
    "FilePath",
    "TargetFile",
    "target_file",
    "target_path",
    "file",
    "File",
    "AbsolutePath",
    "absolute_path",
    "filename",
    "fileName",
    "Filename",
    "FileName",
    "uri",
    "Uri",
    "URI",
    "directory_path",
    "directoryPath",
    "directory",
    "dir",
    "cwd",
    "SearchDirectory",
    "search_directory",
    "searchDirectory",
    "SearchPath",
    "search_path",
    "searchPath",
];

const MAX_JOINED_ARRAY_ITEMS: usize = 4;
const MAX_CONTENT_PREVIEW_BYTES: usize = 160;

pub(super) fn extract_full_path(
    locations: &[ToolCallLocation],
    raw_input: Option<&serde_json::Value>,
) -> Option<std::path::PathBuf> {
    if let Some(loc) = locations.first()
        && !loc.path.as_os_str().is_empty()
    {
        return Some(loc.path.clone());
    }
    if let Some(serde_json::Value::Object(map)) = raw_input
        && let Some(p) = first_non_empty_json_str(map, FILE_PATH_KEYS)
    {
        return Some(std::path::PathBuf::from(p));
    }
    None
}

fn is_abs_or_tilde_path(p: &str) -> bool {
    std::path::Path::new(p).is_absolute() || aera_ui::has_tilde_prefix(p)
}

fn normalize_extracted_file_path(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if starts_with_ignore_ascii_case(trimmed, "file://") {
        return match crate::chat_selection::classify_chat_link(trimmed) {
            Some(crate::chat_selection::ChatLinkTarget::File { path, .. })
                if !path.trim().is_empty() =>
            {
                Some(path)
            }
            _ => None,
        };
    }
    if starts_with_ignore_ascii_case(trimmed, "http://")
        || starts_with_ignore_ascii_case(trimmed, "https://")
        || starts_with_ignore_ascii_case(trimmed, "data:")
        || trimmed.contains("://")
    {
        return None;
    }
    Some(trimmed.to_string())
}

fn extract_file_path_from_json(val: &serde_json::Value, depth: u8) -> Option<String> {
    if depth > 3 {
        return None;
    }
    match val {
        serde_json::Value::Object(map) => {
            if let Some(raw) = first_non_empty_json_str(map, FILE_PATH_KEYS)
                && let Some(norm) = normalize_extracted_file_path(raw)
            {
                return Some(norm);
            }
            for &nested_key in NESTED_PAYLOAD_KEYS {
                if let Some(nested) = map.get(nested_key)
                    && let Some(found) = extract_file_path_from_json(nested, depth + 1)
                {
                    return Some(found);
                }
            }
            None
        }
        serde_json::Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.starts_with('{')
                && let Ok(parsed) = serde_json::from_str::<serde_json::Value>(trimmed)
            {
                return extract_file_path_from_json(&parsed, depth + 1);
            }
            None
        }
        _ => None,
    }
}

fn extract_file_path_from_contents(contents: &[ToolCallContent]) -> Option<String> {
    use agent_client_protocol::v1::schema::EmbeddedResourceResource;

    for c in contents {
        let ToolCallContent::Content(inner) = c else {
            continue;
        };
        let found = match &inner.content {
            ContentBlock::ResourceLink(link) => normalize_extracted_file_path(&link.uri),
            ContentBlock::Resource(res) => match &res.resource {
                EmbeddedResourceResource::TextResourceContents(tc) => {
                    normalize_extracted_file_path(&tc.uri)
                }
                EmbeddedResourceResource::BlobResourceContents(bc) => {
                    normalize_extracted_file_path(&bc.uri)
                }
                _ => None,
            },
            ContentBlock::Image(img) => img.uri.as_deref().and_then(normalize_extracted_file_path),
            _ => None,
        };
        if found.is_some() {
            return found;
        }
    }
    None
}

fn is_line_or_range_suffix(tail: &str) -> bool {
    if !tail.is_empty() && tail.bytes().all(|b| b.is_ascii_digit()) {
        return true;
    }
    let Some((start, end)) = tail.split_once('-') else {
        return false;
    };
    !start.is_empty()
        && !end.is_empty()
        && start.bytes().all(|b| b.is_ascii_digit())
        && end.bytes().all(|b| b.is_ascii_digit())
}

fn extract_path_from_tool_title(raw_title: &str) -> Option<String> {
    let mut s = raw_title.trim();
    for prefix in ["read ", "view ", "open "] {
        if starts_with_ignore_ascii_case(s, prefix) {
            s = s[prefix.len()..].trim();
            break;
        }
    }
    let s = s.trim_matches(|c| matches!(c, '`' | '\'' | '"'));
    if s.is_empty() {
        return None;
    }
    if starts_with_ignore_ascii_case(s, "file://") {
        return normalize_extracted_file_path(s);
    }
    let candidate = match s.rsplit_once(':') {
        Some((prefix, tail))
            if !(prefix.is_empty()
                || (prefix.len() == 1 && prefix.as_bytes()[0].is_ascii_alphabetic()))
                && is_line_or_range_suffix(tail) =>
        {
            prefix
        }
        _ => s,
    };
    if candidate.is_empty() {
        return None;
    }
    let looks_like_path = candidate.starts_with('/')
        || candidate.starts_with("~/")
        || candidate.starts_with("./")
        || candidate.starts_with("../")
        || candidate.contains('/')
        || candidate.contains('\\')
        || (!candidate.chars().any(char::is_whitespace)
            && std::path::Path::new(candidate)
                .extension()
                .is_some_and(|e| !e.is_empty()));
    looks_like_path
        .then(|| normalize_extracted_file_path(candidate))
        .flatten()
}

pub(super) fn extract_tool_file_path(
    badge: ToolBadge,
    raw_title: &str,
    contents: &[ToolCallContent],
    locations: &[ToolCallLocation],
    raw_input: Option<&serde_json::Value>,
    raw_output: Option<&serde_json::Value>,
) -> Option<String> {
    if !matches!(
        badge,
        ToolBadge::Read | ToolBadge::Edit | ToolBadge::Delete | ToolBadge::Move
    ) {
        return None;
    }
    locations
        .first()
        .and_then(|l| normalize_extracted_file_path(&l.path.to_string_lossy()))
        .or_else(|| raw_input.and_then(|v| extract_file_path_from_json(v, 0)))
        .or_else(|| raw_output.and_then(|v| extract_file_path_from_json(v, 0)))
        .or_else(|| extract_file_path_from_contents(contents))
        .or_else(|| extract_path_from_tool_title(raw_title))
}

pub(super) fn merge_tool_file_path(existing: &mut Option<Box<str>>, incoming: Option<String>) {
    let Some(inc) = incoming
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
    else {
        return;
    };
    let should_replace = match existing.as_deref() {
        None => true,
        Some(cur) if cur.trim().is_empty() => true,
        Some(cur) => {
            let cur_is_abs = is_abs_or_tilde_path(cur);
            let inc_is_abs = is_abs_or_tilde_path(&inc);
            let cur_has_sep = cur.contains('/') || cur.contains('\\');
            let inc_has_sep = inc.contains('/') || inc.contains('\\');
            (!cur_is_abs && inc_is_abs) || (!cur_has_sep && inc_has_sep)
        }
    };
    if should_replace {
        *existing = Some(inc.into_boxed_str());
    }
}

pub(super) fn apply_snapshot_diff(
    item: &mut ChatBlockItem,
    path: &std::path::Path,
    old_text: Option<String>,
    new_text: String,
) -> bool {
    let Some(tool) = item.as_tool_call_mut() else {
        return false;
    };
    if !tool.diffs.is_empty() || old_text.as_deref() == Some(new_text.as_str()) {
        return false;
    }
    tool.diffs = vec![ToolDiff::new(
        path.to_string_lossy().to_string(),
        old_text,
        new_text,
    )];
    tool.body_blob = None;
    tool.bump_revision();
    true
}

#[allow(clippy::needless_pass_by_value)]
pub(super) fn apply_tool_update_fields(item: &mut ChatBlockItem, fields: ToolCallUpdateFields) {
    let Some(tool) = item.as_tool_call_mut() else {
        return;
    };
    if let Some(kind) = fields.kind {
        tool.badge = ToolBadge::from_tool_kind(kind);
    }
    if let Some(status) = fields.status {
        tool.status = ToolStatus::from_acp(status);
    }
    let content_slice = fields.content.as_deref().unwrap_or(&[]);
    let loc_slice = fields.locations.as_deref().unwrap_or(&[]);
    let updated_detail = format_tool_detail(
        content_slice,
        loc_slice,
        fields.raw_input.as_ref(),
        fields.raw_output.as_ref(),
    );
    let updated_diffs = extract_tool_diffs(
        tool.badge,
        content_slice,
        loc_slice,
        fields.raw_input.as_ref(),
        fields.raw_output.as_ref(),
    );

    let incoming_title = fields
        .title
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty());
    let updated_file_path = extract_tool_file_path(
        tool.badge,
        incoming_title.unwrap_or(""),
        content_slice,
        loc_slice,
        fields.raw_input.as_ref(),
        fields.raw_output.as_ref(),
    );
    merge_tool_file_path(&mut tool.file_path, updated_file_path);
    let prev_title = tool.title.as_ref();
    let prev_concrete = !is_generic_tool_title(prev_title);

    let next_title = if let Some(explicit) = resolve_explicit_update_title(
        tool.badge,
        prev_title,
        prev_concrete,
        incoming_title,
        loc_slice,
        fields.raw_input.as_ref(),
        fields.raw_output.as_ref(),
    ) {
        explicit
    } else if prev_concrete {
        prev_title.to_string()
    } else if let Some(preview) = extract_content_preview(content_slice) {
        preview
    } else if !updated_detail.is_empty()
        && let Some(preview) = preview_from_text(&updated_detail)
    {
        preview
    } else if !tool.detail.is_empty()
        && let Some(preview) = preview_from_text(&tool.detail)
    {
        preview
    } else if let Some(inc) = incoming_title {
        inc.to_string()
    } else {
        prev_title.to_string()
    };

    tool.title = next_title.into_boxed_str();
    if !tool_badge_allows_diffs(tool.badge) {
        if !tool.diffs.is_empty() {
            tool.diffs.clear();
            tool.body_blob = None;
        }
    } else if !updated_diffs.is_empty() {
        tool.diffs = updated_diffs;
        tool.body_blob = None;
    }
    if !updated_detail.is_empty() {
        tool.detail = updated_detail;
        tool.body_blob = None;
    }
    tool.bump_revision();
}

#[inline]
fn starts_with_ignore_ascii_case(haystack: &str, prefix: &str) -> bool {
    haystack
        .get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
}

#[inline]
pub(super) fn is_placeholder_server_title(raw: &str) -> bool {
    let title = raw.trim();
    if title.is_empty() {
        return true;
    }
    starts_with_ignore_ascii_case(title, "running ")
        || starts_with_ignore_ascii_case(title, "executing ")
        || (starts_with_ignore_ascii_case(title, "run ") && title.ends_with('?'))
}

#[inline]
pub(super) fn is_generic_tool_title(raw: &str) -> bool {
    const GENERIC_NAMES: &[&str] = &[
        "search",
        "web search",
        "web_search",
        "search_web",
        "google_search",
        "grep_search",
        "grep",
        "ripgrep",
        "rg",
        "code_search",
        "find_by_name",
        "find_file",
        "find_files",
        "list_dir",
        "list_directory",
        "search_directory",
        "search_in_file",
        "glob",
        "find",
        "fetch",
        "web_fetch",
        "read_url_content",
        "read_url",
        "tool",
        "search tool",
        "google search",
        "search results",
    ];
    let title = raw.trim();
    if is_placeholder_server_title(title) {
        return true;
    }
    GENERIC_NAMES
        .iter()
        .any(|name| title.eq_ignore_ascii_case(name))
}

pub(super) fn sanitize_server_title(raw: &str) -> Option<&str> {
    let title = raw.trim();
    if is_placeholder_server_title(title) {
        return None;
    }
    Some(title)
}

pub(super) fn short_file_label(path: &str) -> String {
    let p = std::path::Path::new(path);
    p.file_name()
        .and_then(|n| n.to_str())
        .filter(|s| !s.is_empty())
        .map_or_else(|| path.to_string(), str::to_string)
}

#[inline]
fn is_http_url(s: &str) -> bool {
    starts_with_ignore_ascii_case(s, "https://") || starts_with_ignore_ascii_case(s, "http://")
}

pub(super) fn extract_path_and_lines(
    locations: &[ToolCallLocation],
    raw_input: Option<&serde_json::Value>,
    raw_output: Option<&serde_json::Value>,
) -> Option<String> {
    extract_path_and_lines_with_keys(locations, raw_input, raw_output, ALL_PATH_KEYS)
}

fn extract_path_and_lines_with_keys(
    locations: &[ToolCallLocation],
    raw_input: Option<&serde_json::Value>,
    raw_output: Option<&serde_json::Value>,
    path_keys: &[&str],
) -> Option<String> {
    let mut name = locations
        .first()
        .map(|l| l.path.to_string_lossy())
        .filter(|s| !s.is_empty() && !is_http_url(s))
        .map(|s| short_file_label(&s))
        .filter(|s| !s.is_empty());
    let mut start: Option<u64> = locations.first().and_then(|l| l.line.map(u64::from));
    let mut end: Option<u64> = None;

    for payload in [raw_input, raw_output].into_iter().flatten() {
        if let serde_json::Value::Object(map) = payload {
            if name.is_none()
                && let Some(path) = first_non_empty_json_str(map, path_keys)
                && !is_http_url(path)
            {
                let label = short_file_label(path);
                if !label.is_empty() {
                    name = Some(label);
                }
            }
            if name.is_none()
                && let Some(nested_path) = extract_file_path_from_json(payload, 0)
            {
                let label = short_file_label(&nested_path);
                if !label.is_empty() {
                    name = Some(label);
                }
            }
            if start.is_none() {
                start = map
                    .get("StartLine")
                    .or_else(|| map.get("start_line"))
                    .or_else(|| map.get("startLine"))
                    .or_else(|| map.get("line"))
                    .or_else(|| map.get("offset"))
                    .and_then(serde_json::Value::as_u64);
            }
            if end.is_none() {
                end = map
                    .get("EndLine")
                    .or_else(|| map.get("end_line"))
                    .or_else(|| map.get("endLine"))
                    .and_then(serde_json::Value::as_u64)
                    .or_else(|| {
                        let limit = map.get("limit").and_then(serde_json::Value::as_u64)?;
                        start.map(|s| s.saturating_add(limit.saturating_sub(1)))
                    });
            }
        }
    }

    let name = name?;
    Some(match (start, end) {
        (Some(s), Some(e)) if e > s => format!("{name}:{s}-{e}"),
        (Some(s), _) => format!("{name}:{s}"),
        _ => name,
    })
}

fn join_non_empty_strings(arr: &[serde_json::Value]) -> Option<String> {
    let mut out = String::new();
    let mut count = 0usize;
    for item in arr {
        if let Some(s) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
            if count > 0 {
                out.push_str(", ");
            }
            out.push_str(s);
            count += 1;
            if count >= MAX_JOINED_ARRAY_ITEMS {
                break;
            }
        }
    }
    (!out.is_empty()).then_some(out)
}

fn first_json_str_or_array(
    map: &serde_json::Map<String, serde_json::Value>,
    keys: &[&str],
) -> Option<String> {
    for &key in keys {
        let Some(val) = map.get(key) else {
            continue;
        };
        match val {
            serde_json::Value::String(s) => {
                let trimmed = s.trim();
                if !trimmed.is_empty() {
                    return Some(trimmed.to_string());
                }
            }
            serde_json::Value::Array(arr) => {
                if let Some(joined) = join_non_empty_strings(arr) {
                    return Some(joined);
                }
            }
            _ => {}
        }
    }
    None
}

fn extract_from_json_value(
    val: &serde_json::Value,
    primary_keys: &[&str],
    secondary_keys: Option<&[&str]>,
    allow_plain_string: bool,
    depth: u8,
) -> Option<String> {
    if depth > 3 {
        return None;
    }
    match val {
        serde_json::Value::Object(map) => {
            if let Some(found) = first_json_str_or_array(map, primary_keys) {
                return Some(found);
            }
            for &nested_key in NESTED_PAYLOAD_KEYS {
                if let Some(nested) = map.get(nested_key)
                    && let Some(found) = extract_from_json_value(
                        nested,
                        primary_keys,
                        secondary_keys,
                        false,
                        depth + 1,
                    )
                {
                    return Some(found);
                }
            }
            if let Some(sec_keys) = secondary_keys
                && let Some(found) = first_json_str_or_array(map, sec_keys)
            {
                return Some(found);
            }
            for list_key in ["results", "groundingChunks"] {
                if let Some(serde_json::Value::Array(items)) = map.get(list_key) {
                    for item in items {
                        if let Some(found) = extract_from_json_value(
                            item,
                            &["query", "title", "url", "uri"],
                            None,
                            false,
                            depth + 1,
                        ) {
                            return Some(found);
                        }
                        if let Some(web) = item.get("web")
                            && let Some(found) = extract_from_json_value(
                                web,
                                &["title", "uri", "url"],
                                None,
                                false,
                                depth + 1,
                            )
                        {
                            return Some(found);
                        }
                    }
                }
            }
            None
        }
        serde_json::Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return None;
            }
            if (trimmed.starts_with('{') || trimmed.starts_with('['))
                && let Ok(parsed) = serde_json::from_str::<serde_json::Value>(trimmed)
            {
                return extract_from_json_value(
                    &parsed,
                    primary_keys,
                    secondary_keys,
                    allow_plain_string,
                    depth + 1,
                );
            }
            (depth == 0 && allow_plain_string).then(|| trimmed.to_string())
        }
        serde_json::Value::Array(arr) => {
            if (depth > 0 || allow_plain_string)
                && let Some(joined) = join_non_empty_strings(arr)
            {
                return Some(joined);
            }
            for item in arr {
                if let Some(found) =
                    extract_from_json_value(item, primary_keys, secondary_keys, false, depth + 1)
                {
                    return Some(found);
                }
            }
            None
        }
        _ => None,
    }
}

fn extract_search_query(
    raw_input: Option<&serde_json::Value>,
    raw_output: Option<&serde_json::Value>,
    allow_desc_fallback: bool,
) -> Option<String> {
    let sec = allow_desc_fallback.then_some(DESC_KEYS);
    if let Some(inp) = raw_input
        && let Some(found) = extract_from_json_value(inp, SEARCH_QUERY_KEYS, sec, true, 0)
    {
        return Some(found);
    }
    if let Some(out) = raw_output
        && let Some(found) = extract_from_json_value(out, SEARCH_QUERY_KEYS, sec, false, 0)
    {
        return Some(found);
    }
    None
}

pub(super) fn extract_tool_desc(
    raw_input: Option<&serde_json::Value>,
    raw_output: Option<&serde_json::Value>,
) -> Option<String> {
    if let Some(inp) = raw_input
        && let Some(found) =
            extract_from_json_value(inp, DESC_KEYS, Some(SEARCH_QUERY_KEYS), true, 0)
    {
        return Some(found);
    }
    if let Some(out) = raw_output
        && let Some(found) =
            extract_from_json_value(out, DESC_KEYS, Some(SEARCH_QUERY_KEYS), false, 0)
    {
        return Some(found);
    }
    None
}

fn preview_from_text(text: &str) -> Option<String> {
    for line in text.lines() {
        let cleaned = line.trim().trim_start_matches(['#', '*', '-', '>']).trim();
        if cleaned.is_empty() {
            continue;
        }
        if cleaned.len() <= MAX_CONTENT_PREVIEW_BYTES {
            return Some(cleaned.to_string());
        }
        let mut end = MAX_CONTENT_PREVIEW_BYTES;
        while end > 0 && !cleaned.is_char_boundary(end) {
            end -= 1;
        }
        let slice = cleaned[..end].trim_end();
        if !slice.is_empty() {
            return Some(format!("{slice}…"));
        }
    }
    None
}

fn extract_content_preview(contents: &[ToolCallContent]) -> Option<String> {
    for c in contents {
        if let ToolCallContent::Content(inner) = c {
            let text = extract_text_from_block(&inner.content);
            if let Some(preview) = preview_from_text(&text) {
                return Some(preview);
            }
        }
    }
    None
}

fn format_search_query_with_scope(
    query: String,
    locations: &[ToolCallLocation],
    raw_input: Option<&serde_json::Value>,
    raw_output: Option<&serde_json::Value>,
) -> String {
    if let Some(dir) =
        extract_path_and_lines_with_keys(locations, raw_input, raw_output, EXPLICIT_PATH_KEYS)
        && dir != "."
        && !query.contains(&dir)
    {
        return format!("{query} ({dir})");
    }
    query
}

fn resolve_explicit_update_title(
    badge: ToolBadge,
    prev_title: &str,
    prev_concrete: bool,
    incoming_title: Option<&str>,
    locations: &[ToolCallLocation],
    raw_input: Option<&serde_json::Value>,
    raw_output: Option<&serde_json::Value>,
) -> Option<String> {
    if badge == ToolBadge::Search {
        let query_output = (!prev_concrete).then_some(raw_output).flatten();
        if let Some(query) = extract_search_query(raw_input, query_output, !prev_concrete) {
            return Some(format_search_query_with_scope(
                query,
                locations,
                raw_input,
                query_output,
            ));
        }
        if let Some(inc) = incoming_title
            && !is_generic_tool_title(inc)
        {
            return Some(inc.to_string());
        }
        if !prev_concrete
            && let Some(path_label) = extract_path_and_lines(locations, raw_input, raw_output)
        {
            return Some(path_label);
        }
        return None;
    }

    if matches!(
        badge,
        ToolBadge::Read | ToolBadge::Edit | ToolBadge::Delete | ToolBadge::Move
    ) && let Some(path_label) = extract_path_and_lines(locations, raw_input, raw_output)
    {
        return Some(path_label);
    }

    if let Some(inc) = incoming_title
        && !is_generic_tool_title(inc)
    {
        return Some(inc.to_string());
    }

    if !prev_concrete || raw_input.is_some() {
        let desc_source_input = raw_input;
        let desc_source_output = (!prev_concrete).then_some(raw_output).flatten();
        if let Some(desc) = extract_tool_desc(desc_source_input, desc_source_output) {
            return Some(desc);
        }
    }

    if prev_concrete && incoming_title.is_some_and(is_generic_tool_title) {
        return Some(prev_title.to_string());
    }

    None
}

pub(super) fn resolve_tool_title(
    badge: ToolBadge,
    raw_title: &str,
    contents: &[ToolCallContent],
    locations: &[ToolCallLocation],
    raw_input: Option<&serde_json::Value>,
    raw_output: Option<&serde_json::Value>,
) -> String {
    if badge == ToolBadge::Search {
        if let Some(query) = extract_search_query(raw_input, raw_output, false) {
            return format_search_query_with_scope(query, locations, raw_input, raw_output);
        }
        if let Some(cleaned) = sanitize_server_title(raw_title)
            && !is_generic_tool_title(cleaned)
        {
            return cleaned.to_string();
        }
        if let Some(path_label) =
            extract_path_and_lines_with_keys(locations, raw_input, raw_output, EXPLICIT_PATH_KEYS)
        {
            return path_label;
        }
        if let Some(desc) = extract_tool_desc(raw_input, raw_output) {
            return desc;
        }
        if let Some(path_label) = extract_path_and_lines(locations, raw_input, raw_output) {
            return path_label;
        }
        if let Some(preview) = extract_content_preview(contents) {
            return preview;
        }
        return raw_title.trim().to_string();
    }

    if matches!(
        badge,
        ToolBadge::Read | ToolBadge::Edit | ToolBadge::Delete | ToolBadge::Move
    ) && let Some(path_label) = extract_path_and_lines(locations, raw_input, raw_output)
    {
        return path_label;
    }

    if let Some(cleaned) = sanitize_server_title(raw_title)
        && !is_generic_tool_title(cleaned)
    {
        return cleaned.to_string();
    }

    if let Some(desc) = extract_tool_desc(raw_input, raw_output) {
        return desc;
    }

    if let Some(cleaned) = sanitize_server_title(raw_title) {
        return cleaned.to_string();
    }

    if let Some(preview) = extract_content_preview(contents) {
        return preview;
    }

    raw_title.trim().to_string()
}

pub(super) fn first_non_empty_json_str<'a>(
    map: &'a serde_json::Map<String, serde_json::Value>,
    keys: &[&str],
) -> Option<&'a str> {
    keys.iter().find_map(|k| {
        map.get(*k)
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
    })
}

pub(super) fn first_json_str(
    map: &serde_json::Map<String, serde_json::Value>,
    keys: &[&str],
) -> Option<String> {
    keys.iter()
        .find_map(|k| map.get(*k).and_then(|v| v.as_str()))
        .map(str::to_string)
}

#[inline]
const fn tool_badge_allows_diffs(badge: ToolBadge) -> bool {
    matches!(
        badge,
        ToolBadge::Edit | ToolBadge::Delete | ToolBadge::Move | ToolBadge::Tool
    )
}

pub(super) fn extract_tool_diffs(
    badge: ToolBadge,
    contents: &[ToolCallContent],
    locations: &[ToolCallLocation],
    raw_input: Option<&serde_json::Value>,
    raw_output: Option<&serde_json::Value>,
) -> Vec<ToolDiff> {
    if !tool_badge_allows_diffs(badge) {
        return Vec::new();
    }

    let mut diffs: Vec<ToolDiff> = contents
        .iter()
        .filter_map(|c| match c {
            ToolCallContent::Diff(diff) => Some(ToolDiff::new(
                diff.path.to_string_lossy().to_string(),
                diff.old_text.clone(),
                diff.new_text.clone(),
            )),
            _ => None,
        })
        .collect();
    if !diffs.is_empty() {
        return diffs;
    }

    let loc_path = locations
        .first()
        .map_or_default(|l| l.path.to_string_lossy().to_string());
    let allow_loose_text_or_patch = badge == ToolBadge::Edit;

    let payloads: [Option<&serde_json::Value>; 2] = if allow_loose_text_or_patch {
        [raw_input, raw_output]
    } else {
        // Non-Edit tools (e.g. ToolKind::Other wrapping a shell command) must not
        // scrape diffs out of raw_output stdout or bare "content"/"text" fields.
        [raw_input, None]
    };

    for payload in payloads.into_iter().flatten() {
        extract_diffs_from_json(payload, &loc_path, &mut diffs, 0, allow_loose_text_or_patch);
        if !diffs.is_empty() {
            return diffs;
        }
    }

    if allow_loose_text_or_patch {
        for c in contents {
            if let ToolCallContent::Content(inner) = c {
                let text = extract_text_from_block(&inner.content);
                if let Some(parsed) = parse_unified_diff(&text, &loc_path) {
                    diffs.extend(parsed);
                }
            }
        }
    }
    diffs
}

pub(super) fn extract_diffs_from_json(
    val: &serde_json::Value,
    fallback_path: &str,
    diffs: &mut Vec<ToolDiff>,
    depth: u8,
    allow_loose_text_or_patch: bool,
) {
    if depth > 3 {
        return;
    }
    let serde_json::Value::Object(map) = val else {
        if allow_loose_text_or_patch {
            if let serde_json::Value::String(s) = val {
                let trimmed = s.trim();
                if (trimmed.starts_with('{') || trimmed.starts_with('['))
                    && let Ok(parsed_json) = serde_json::from_str::<serde_json::Value>(trimmed)
                {
                    extract_diffs_from_json(
                        &parsed_json,
                        fallback_path,
                        diffs,
                        depth + 1,
                        allow_loose_text_or_patch,
                    );
                    if !diffs.is_empty() {
                        return;
                    }
                }
                if let Some(parsed) = parse_unified_diff(s, fallback_path) {
                    diffs.extend(parsed);
                }
            } else if let serde_json::Value::Array(arr) = val {
                for item in arr {
                    extract_diffs_from_json(
                        item,
                        fallback_path,
                        diffs,
                        depth + 1,
                        allow_loose_text_or_patch,
                    );
                }
            }
        }
        return;
    };

    let path = first_non_empty_json_str(
        map,
        &[
            "TargetFile",
            "file_path",
            "path",
            "file",
            "filename",
            "AbsolutePath",
        ],
    )
    .map_or_else(|| fallback_path.to_string(), str::to_string);

    for array_key in ["ReplacementChunks", "edits", "changes"] {
        if let Some(chunks) = map.get(array_key).and_then(|v| v.as_array()) {
            for chunk in chunks {
                if let Some(cmap) = chunk.as_object() {
                    let chunk_path = first_non_empty_json_str(cmap, &["path", "file_path", "file"])
                        .map_or_else(|| path.clone(), str::to_string);
                    let old_text = first_json_str(
                        cmap,
                        &[
                            "TargetContent",
                            "target_content",
                            "old_string",
                            "oldText",
                            "old_text",
                            "old_content",
                        ],
                    );
                    if let Some(new_text) = first_json_str(
                        cmap,
                        &[
                            "ReplacementContent",
                            "replacement_content",
                            "new_string",
                            "newText",
                            "new_text",
                            "new_content",
                        ],
                    ) {
                        diffs.push(ToolDiff::new(chunk_path, old_text, new_text));
                    }
                }
            }
            if !diffs.is_empty() {
                return;
            }
        }
    }

    if allow_loose_text_or_patch {
        for diff_key in ["diff", "patch", "fileDiff", "unified_diff"] {
            if let Some(diff_str) = map.get(diff_key).and_then(|v| v.as_str())
                && let Some(parsed) = parse_unified_diff(diff_str, &path)
            {
                diffs.extend(parsed);
                return;
            }
        }
    }

    let old_text = first_json_str(
        map,
        &[
            "old_content",
            "oldContent",
            "oldText",
            "old_text",
            "TargetContent",
            "target_content",
            "old_string",
            "old_str",
            "original_text",
            "original",
            "before",
        ],
    );
    let new_text = first_json_str(
        map,
        &[
            "new_content",
            "newContent",
            "newText",
            "new_text",
            "ReplacementContent",
            "replacement_content",
            "CodeContent",
            "new_string",
            "new_str",
            "replacement",
            "content",
            "text",
        ],
    );

    if let Some(new_text) = new_text
        && (old_text.is_some() || (allow_loose_text_or_patch && !path.is_empty()))
    {
        diffs.push(ToolDiff::new(path, old_text, new_text));
        return;
    }

    for nested_key in [
        "result", "data", "output", "metadata", "payload", "response",
    ] {
        if let Some(nested) = map.get(nested_key) {
            extract_diffs_from_json(nested, &path, diffs, depth + 1, allow_loose_text_or_patch);
            if !diffs.is_empty() {
                return;
            }
        }
    }
}

pub(super) fn parse_unified_diff(text: &str, fallback_path: &str) -> Option<Vec<ToolDiff>> {
    if !(text.contains("@@")
        || text.contains("\n- ")
        || text.contains("\n+ ")
        || (text.contains("\n-") && text.contains("\n+")))
    {
        return None;
    }
    let mut diffs = Vec::new();
    let mut has_diff_markers = false;
    let mut has_file_changes = false;
    let mut in_hunk = false;
    let mut current_path = fallback_path;
    let mut pending_old_path: Option<&str> = None;
    let mut old_lines: Vec<&str> = Vec::new();
    let mut new_lines: Vec<&str> = Vec::new();

    let flush_file = |diffs: &mut Vec<ToolDiff>,
                      has_markers: bool,
                      has_changes: &mut bool,
                      path: &str,
                      old: &mut Vec<&str>,
                      new: &mut Vec<&str>| {
        if has_markers && *has_changes && (!old.is_empty() || !new.is_empty()) {
            let old_text = (!old.is_empty()).then(|| old.join("\n"));
            diffs.push(ToolDiff::new(path, old_text, new.join("\n")));
        }
        old.clear();
        new.clear();
        *has_changes = false;
    };

    for line in text.lines() {
        if line.starts_with("diff --git ") {
            flush_file(
                &mut diffs,
                has_diff_markers,
                &mut has_file_changes,
                current_path,
                &mut old_lines,
                &mut new_lines,
            );
            current_path = fallback_path;
            pending_old_path = None;
            has_diff_markers = true;
            in_hunk = false;
        } else if let Some(rest) = line
            .strip_prefix("--- ")
            .filter(|r| !in_hunk || r.starts_with("a/") || *r == "/dev/null")
        {
            if !old_lines.is_empty() || !new_lines.is_empty() {
                flush_file(
                    &mut diffs,
                    has_diff_markers,
                    &mut has_file_changes,
                    current_path,
                    &mut old_lines,
                    &mut new_lines,
                );
                current_path = fallback_path;
            }
            let cleaned = rest.strip_prefix("a/").unwrap_or(rest).trim();
            pending_old_path = (!cleaned.is_empty() && cleaned != "/dev/null").then_some(cleaned);
            has_diff_markers = true;
            in_hunk = false;
        } else if let Some(rest) = line
            .strip_prefix("+++ ")
            .filter(|r| !in_hunk || r.starts_with("b/") || *r == "/dev/null")
        {
            let cleaned = rest.strip_prefix("b/").unwrap_or(rest).trim();
            if !cleaned.is_empty() && cleaned != "/dev/null" {
                current_path = cleaned;
            } else if cleaned == "/dev/null"
                && let Some(old_path) = pending_old_path
            {
                current_path = old_path;
            }
            has_diff_markers = true;
            in_hunk = false;
        } else if line.starts_with("@@") {
            has_diff_markers = true;
            in_hunk = true;
        } else if let Some(rest) = line.strip_prefix('-') {
            old_lines.push(rest);
            has_file_changes = true;
        } else if let Some(rest) = line.strip_prefix('+') {
            new_lines.push(rest);
            has_file_changes = true;
        } else if let Some(rest) = line.strip_prefix(' ') {
            old_lines.push(rest);
            new_lines.push(rest);
        }
    }

    flush_file(
        &mut diffs,
        has_diff_markers,
        &mut has_file_changes,
        current_path,
        &mut old_lines,
        &mut new_lines,
    );

    (!diffs.is_empty()).then_some(diffs)
}

pub(super) fn is_image_mime(mime: &str) -> bool {
    crate::inline_image::gpui_format_from_mime(mime).is_some()
        || mime
            .split(';')
            .next()
            .unwrap_or(mime)
            .trim()
            .to_ascii_lowercase()
            .starts_with("image/")
}

pub(super) fn is_raster_image_uri(uri: &str) -> bool {
    match crate::chat_selection::classify_chat_link(uri) {
        Some(crate::chat_selection::ChatLinkTarget::File { path, .. }) => {
            crate::inline_image::is_raster_image_path(std::path::Path::new(&path))
        }
        _ => false,
    }
}

pub(super) fn push_text_from_block(block: &ContentBlock, dst: &mut String) {
    match block {
        ContentBlock::Text(t) => dst.push_str(&t.text),
        ContentBlock::ResourceLink(r) => {
            use std::fmt::Write as _;
            let _ = write!(dst, "[{}]({})", r.name, r.uri);
        }
        _ => {}
    }
}

pub(super) fn extract_text_from_block(block: &ContentBlock) -> String {
    let mut out = String::new();
    push_text_from_block(block, &mut out);
    out
}

pub(super) fn tool_kind_group_label(kind: ToolKind) -> &'static str {
    match kind {
        ToolKind::Execute => "shell",
        ToolKind::Read => "read",
        ToolKind::Edit => "edit",
        ToolKind::Search => "search",
        ToolKind::Think => "think",
        ToolKind::Fetch => "fetch",
        _ => "tool",
    }
}

pub(super) fn pluralize_group_category(category: &str, count: usize) -> String {
    if count == 1 {
        return match category {
            "tools" => "tool".to_string(),
            _ => category.to_string(),
        };
    }
    match category {
        "shell" => "shells".to_string(),
        "read" => "reads".to_string(),
        "edit" => "edits".to_string(),
        "search" => "searches".to_string(),
        "fetch" => "fetches".to_string(),
        "tool" | "tools" => "tools".to_string(),
        other if other.ends_with('s') => other.to_string(),
        other => format!("{other}s"),
    }
}

pub(super) fn format_tool_contents(contents: &[ToolCallContent]) -> String {
    let mut parts = Vec::new();
    for c in contents {
        match c {
            ToolCallContent::Content(inner) => {
                let text = extract_text_from_block(&inner.content);
                if !text.is_empty() {
                    parts.push(text);
                }
            }
            ToolCallContent::Diff(diff) => {
                let mut block = format!("File: {}", diff.path.display());
                if let Some(old) = &diff.old_text {
                    for line in old.lines() {
                        block.push_str("\n- ");
                        block.push_str(line);
                    }
                }
                for line in diff.new_text.lines() {
                    block.push_str("\n+ ");
                    block.push_str(line);
                }
                parts.push(block);
            }
            ToolCallContent::Terminal(term) => {
                parts.push(format!("Terminal: {}", term.terminal_id));
            }
            ToolCallContent::Session(s) => {
                parts.push(format!("Session: {}", s.session_id));
            }
            _ => {}
        }
    }
    parts.join("\n\n")
}

pub(super) fn format_json_value(val: &serde_json::Value) -> String {
    match val {
        serde_json::Value::Null => String::new(),
        serde_json::Value::String(s) => s.trim().to_string(),
        serde_json::Value::Object(map) => {
            if map.is_empty() {
                return String::new();
            }
            for key in [
                "combinedOutput",
                "output",
                "stdout",
                "stderr",
                "formatted_output",
                "content",
                "text",
                "result",
                "error",
                "message",
                "commandLine",
                "command",
                "path",
                "file_path",
            ] {
                if let Some(serde_json::Value::String(s)) = map.get(key)
                    && !s.trim().is_empty()
                {
                    return s.trim().to_string();
                }
            }
            serde_json::to_string_pretty(val).unwrap_or_default()
        }
        _ => serde_json::to_string_pretty(val).unwrap_or_default(),
    }
}

pub(super) fn format_tool_detail(
    contents: &[ToolCallContent],
    locations: &[ToolCallLocation],
    raw_input: Option<&serde_json::Value>,
    raw_output: Option<&serde_json::Value>,
) -> String {
    let from_contents = format_tool_contents(contents);
    if !from_contents.is_empty() {
        return from_contents;
    }

    let mut sections = Vec::new();
    if let Some(out) = raw_output.map(format_json_value).filter(|s| !s.is_empty()) {
        sections.push(out);
    }
    if sections.is_empty()
        && let Some(inp) = raw_input.map(format_json_value).filter(|s| !s.is_empty())
    {
        sections.push(inp);
    }
    if sections.is_empty() && !locations.is_empty() {
        let locs: Vec<String> = locations
            .iter()
            .map(|l| match l.line {
                Some(line) => format!("{}:{line}", l.path.display()),
                None => l.path.display().to_string(),
            })
            .collect();
        sections.push(locs.join("\n"));
    }
    sections.join("\n\n")
}
