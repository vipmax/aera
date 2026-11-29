use super::{
    ChatBlockItem, ContentBlock, ToolCallContent, ToolCallLocation, ToolCallStatus,
    ToolCallUpdateFields, ToolDiff, ToolKind,
};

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
        && let Some(p) = first_json_str(
            map,
            &[
                "path",
                "file_path",
                "filePath",
                "TargetFile",
                "target_file",
                "target_path",
                "file",
                "AbsolutePath",
                "absolute_path",
            ],
        )
    {
        return Some(std::path::PathBuf::from(p));
    }
    None
}

pub(super) fn maybe_apply_snapshot_diff(
    item: &mut ChatBlockItem,
    snapshot: Option<(std::path::PathBuf, Option<String>)>,
) {
    if !item.tool_diffs.is_empty() {
        return;
    }
    let Some((path, old_text)) = snapshot else {
        return;
    };
    let Ok(new_text) = std::fs::read_to_string(&path) else {
        return;
    };
    if old_text.as_deref() == Some(new_text.as_str()) {
        return;
    }
    item.tool_diffs = vec![ToolDiff::new(
        path.to_string_lossy().to_string(),
        old_text,
        new_text,
    )];
}

#[allow(clippy::needless_pass_by_value)]
pub(super) fn apply_tool_update_fields(item: &mut ChatBlockItem, fields: ToolCallUpdateFields) {
    if let Some(kind) = fields.kind {
        item.code_lang = tool_kind_badge(kind).to_string();
    }
    if let Some(status) = fields.status {
        item.tool_status = tool_status_str(status).to_string();
    }
    let content_slice = fields.content.as_deref().unwrap_or(&[]);
    let loc_slice = fields.locations.as_deref().unwrap_or(&[]);
    let next_title = fields.title.as_deref().unwrap_or(&item.tool_title);
    item.tool_title = resolve_tool_title(
        &item.code_lang,
        next_title,
        loc_slice,
        fields.raw_input.as_ref(),
        fields.raw_output.as_ref(),
    );
    let updated_detail = format_tool_detail(
        content_slice,
        loc_slice,
        fields.raw_input.as_ref(),
        fields.raw_output.as_ref(),
    );
    let updated_diffs = extract_tool_diffs(
        content_slice,
        loc_slice,
        fields.raw_input.as_ref(),
        fields.raw_output.as_ref(),
    );
    if !updated_diffs.is_empty() {
        item.tool_diffs = updated_diffs;
    }
    if !updated_detail.is_empty() {
        item.tool_detail = updated_detail;
        item.raw_text = format!(
            "{} — {}\n{}",
            item.code_lang, item.tool_title, item.tool_detail
        );
    }
}

pub(super) fn sanitize_server_title(raw: &str) -> Option<&str> {
    let title = raw.trim();
    if title.is_empty() {
        return None;
    }
    let lower = title.to_ascii_lowercase();
    if lower.starts_with("running ") || lower.starts_with("executing ") {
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

pub(super) fn extract_path_and_lines(
    locations: &[ToolCallLocation],
    raw_input: Option<&serde_json::Value>,
    raw_output: Option<&serde_json::Value>,
) -> Option<String> {
    let mut name = locations
        .first()
        .map(|l| short_file_label(&l.path.to_string_lossy()))
        .filter(|s| !s.is_empty());
    let mut start: Option<u64> = locations.first().and_then(|l| l.line.map(u64::from));
    let mut end: Option<u64> = None;

    for payload in [raw_input, raw_output].into_iter().flatten() {
        if let serde_json::Value::Object(map) = payload {
            if name.is_none()
                && let Some(path) = first_json_str(
                    map,
                    &[
                        "path",
                        "file_path",
                        "filePath",
                        "TargetFile",
                        "target_file",
                        "target_path",
                        "file",
                        "AbsolutePath",
                        "absolute_path",
                        "filename",
                        "fileName",
                        "uri",
                        "directory_path",
                        "directoryPath",
                        "directory",
                        "dir",
                        "cwd",
                        "SearchDirectory",
                        "search_directory",
                        "searchDirectory",
                    ],
                )
            {
                let label = short_file_label(&path);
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

pub(super) fn extract_tool_desc(
    raw_input: Option<&serde_json::Value>,
    raw_output: Option<&serde_json::Value>,
) -> Option<String> {
    for payload in [raw_input, raw_output].into_iter().flatten() {
        if let serde_json::Value::Object(map) = payload
            && let Some(desc) = first_json_str(
                map,
                &[
                    "description",
                    "Description",
                    "Instruction",
                    "instruction",
                    "toolSummary",
                    "summary",
                    "title",
                    "label",
                    "prompt",
                    "query",
                    "Query",
                    "pattern",
                    "Pattern",
                    "searchTerm",
                    "search_term",
                ],
            )
        {
            return Some(desc);
        }
    }
    None
}

pub(super) fn resolve_tool_title(
    badge: &str,
    raw_title: &str,
    locations: &[ToolCallLocation],
    raw_input: Option<&serde_json::Value>,
    raw_output: Option<&serde_json::Value>,
) -> String {
    if matches!(badge, "Read" | "Edit" | "Delete" | "Move" | "Search")
        && let Some(path_label) = extract_path_and_lines(locations, raw_input, raw_output)
    {
        return path_label;
    }

    if let Some(cleaned) = sanitize_server_title(raw_title) {
        return cleaned.to_string();
    }

    extract_tool_desc(raw_input, raw_output).unwrap_or_else(|| raw_title.to_string())
}

pub(super) fn first_json_str(
    map: &serde_json::Map<String, serde_json::Value>,
    keys: &[&str],
) -> Option<String> {
    keys.iter()
        .find_map(|k| map.get(*k).and_then(|v| v.as_str()))
        .map(str::to_string)
}

pub(super) fn extract_tool_diffs(
    contents: &[ToolCallContent],
    locations: &[ToolCallLocation],
    raw_input: Option<&serde_json::Value>,
    raw_output: Option<&serde_json::Value>,
) -> Vec<ToolDiff> {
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

    for payload in [raw_input, raw_output].into_iter().flatten() {
        extract_diffs_from_json(payload, &loc_path, &mut diffs, 0);
        if !diffs.is_empty() {
            return diffs;
        }
    }

    for c in contents {
        if let ToolCallContent::Content(inner) = c {
            let text = extract_text_from_block(&inner.content);
            if let Some(parsed) = parse_unified_diff(&text, &loc_path) {
                diffs.extend(parsed);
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
) {
    if depth > 3 {
        return;
    }
    let serde_json::Value::Object(map) = val else {
        if let serde_json::Value::String(s) = val {
            let trimmed = s.trim();
            if (trimmed.starts_with('{') || trimmed.starts_with('['))
                && let Ok(parsed_json) = serde_json::from_str::<serde_json::Value>(trimmed)
            {
                extract_diffs_from_json(&parsed_json, fallback_path, diffs, depth + 1);
                if !diffs.is_empty() {
                    return;
                }
            }
            if let Some(parsed) = parse_unified_diff(s, fallback_path) {
                diffs.extend(parsed);
            }
        } else if let serde_json::Value::Array(arr) = val {
            for item in arr {
                extract_diffs_from_json(item, fallback_path, diffs, depth + 1);
            }
        }
        return;
    };

    let path = first_json_str(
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
    .unwrap_or_else(|| fallback_path.to_string());

    for array_key in ["ReplacementChunks", "edits", "changes"] {
        if let Some(chunks) = map.get(array_key).and_then(|v| v.as_array()) {
            for chunk in chunks {
                if let Some(cmap) = chunk.as_object() {
                    let chunk_path = first_json_str(cmap, &["path", "file_path", "file"])
                        .unwrap_or_else(|| path.clone());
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

    for diff_key in ["diff", "patch", "fileDiff", "unified_diff"] {
        if let Some(diff_str) = map.get(diff_key).and_then(|v| v.as_str())
            && let Some(parsed) = parse_unified_diff(diff_str, &path)
        {
            diffs.extend(parsed);
            return;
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
        && (old_text.is_some() || !path.is_empty())
    {
        diffs.push(ToolDiff::new(path, old_text, new_text));
        return;
    }

    for nested_key in [
        "result", "data", "output", "metadata", "payload", "response",
    ] {
        if let Some(nested) = map.get(nested_key) {
            extract_diffs_from_json(nested, &path, diffs, depth + 1);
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
    let mut has_diff_markers = false;
    let mut path = fallback_path.to_string();
    let mut old_lines = Vec::new();
    let mut new_lines = Vec::new();
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("+++ ") {
            let cleaned = rest.strip_prefix("b/").unwrap_or(rest).trim();
            if !cleaned.is_empty() && cleaned != "/dev/null" {
                path = cleaned.to_string();
            }
            has_diff_markers = true;
        } else if line.starts_with("--- ") || line.starts_with("@@") {
            has_diff_markers = true;
        } else if let Some(rest) = line.strip_prefix('-') {
            old_lines.push(rest);
        } else if let Some(rest) = line.strip_prefix('+') {
            new_lines.push(rest);
        } else if let Some(rest) = line.strip_prefix(' ') {
            old_lines.push(rest);
            new_lines.push(rest);
        }
    }
    if !has_diff_markers || (old_lines.is_empty() && new_lines.is_empty()) {
        return None;
    }
    let old_text = (!old_lines.is_empty()).then(|| old_lines.join("\n"));
    Some(vec![ToolDiff::new(path, old_text, new_lines.join("\n"))])
}

pub(super) fn extract_text_from_block(block: &ContentBlock) -> String {
    match block {
        ContentBlock::Text(t) => t.text.clone(),
        ContentBlock::ResourceLink(r) => format!("[{}]({})", r.name, r.uri),
        _ => String::new(),
    }
}

pub(super) fn tool_kind_badge(kind: ToolKind) -> &'static str {
    match kind {
        ToolKind::Read => "Read",
        ToolKind::Edit => "Edit",
        ToolKind::Delete => "Delete",
        ToolKind::Move => "Move",
        ToolKind::Search => "Search",
        ToolKind::Execute => "Run",
        ToolKind::Think => "Think",
        ToolKind::Fetch => "Fetch",
        ToolKind::SwitchMode => "Mode",
        _ => "Tool",
    }
}

pub(super) fn tool_kind_group_label(kind: ToolKind) -> &'static str {
    match kind {
        ToolKind::Execute => "shell",
        ToolKind::Read => "read",
        ToolKind::Edit => "edit",
        ToolKind::Search => "search",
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

pub(super) fn tool_status_str(status: ToolCallStatus) -> &'static str {
    match status {
        ToolCallStatus::InProgress => "in_progress",
        ToolCallStatus::Completed => "completed",
        ToolCallStatus::Failed => "failed",
        _ => "pending",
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
