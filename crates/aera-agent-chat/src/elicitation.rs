//! Pure ACP v1 Elicitation data model, schema conversion, and form validation.
//!
//! Keeps protocol conversion and validation decoupled from GPUI rendering so it
//! can be unit-tested without a window.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use agent_client_protocol::v1::schema::{
    CreateElicitationRequest, CreateElicitationResponse, ElicitationAcceptAction,
    ElicitationAction, ElicitationContentValue, ElicitationMode, ElicitationPropertySchema,
    ElicitationSchema, ElicitationScope, MultiSelectItems, SessionId, StringFormat,
};

/// A selectable option for single-select or multi-select elicitation fields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ElicitationChoice {
    pub value: String,
    pub title: String,
    pub description: Option<String>,
}

/// Typed field schema extracted from an ACP `ElicitationPropertySchema`.
#[derive(Debug, Clone, PartialEq)]
pub enum ElicitationFieldKind {
    Text {
        format_hint: Option<String>,
        min_length: Option<u32>,
        max_length: Option<u32>,
        default: Option<String>,
    },
    SingleSelect {
        choices: Vec<ElicitationChoice>,
        default: Option<String>,
    },
    MultiSelect {
        choices: Vec<ElicitationChoice>,
        min_items: Option<u64>,
        max_items: Option<u64>,
        default: Vec<String>,
    },
    Boolean {
        default: bool,
    },
    Integer {
        minimum: Option<i64>,
        maximum: Option<i64>,
        default: Option<i64>,
    },
    Number {
        minimum: Option<f64>,
        maximum: Option<f64>,
        default: Option<f64>,
    },
}

/// One normalized form field in a form-mode elicitation request.
#[derive(Debug, Clone, PartialEq)]
pub struct ElicitationField {
    pub key: String,
    pub title: String,
    pub description: Option<String>,
    pub required: bool,
    pub kind: ElicitationFieldKind,
}

/// Logical question/field group for UI rendering.
///
/// Pairs a choice field (`SingleSelect` / `MultiSelect`) with its optional
/// companion free-form `"Other"` text field when present.
#[derive(Debug, Clone, PartialEq)]
pub struct ElicitationFieldGroup {
    pub field: ElicitationField,
    pub other_field: Option<ElicitationField>,
}

/// Normalized ACP elicitation request ready for UI rendering.
#[derive(Debug, Clone, PartialEq)]
pub enum ElicitationRequestData {
    Form {
        message: String,
        title: Option<String>,
        description: Option<String>,
        fields: Vec<ElicitationField>,
    },
    Url {
        elicitation_id: String,
        message: String,
        url: String,
    },
}

impl ElicitationRequestData {
    #[must_use]
    pub fn message(&self) -> &str {
        match self {
            Self::Form { message, .. } | Self::Url { message, .. } => message,
        }
    }

    #[must_use]
    pub fn url_elicitation_id(&self) -> Option<&str> {
        match self {
            Self::Url { elicitation_id, .. } => Some(elicitation_id.as_str()),
            Self::Form { .. } => None,
        }
    }
}

/// Client-side value submitted for an elicitation form field.
#[derive(Debug, Clone, PartialEq)]
pub enum ElicitationValue {
    String(String),
    Integer(i64),
    Number(f64),
    Boolean(bool),
    StringArray(Vec<String>),
}

/// User decision returned to the ACP agent for an elicitation request.
#[derive(Debug, Clone, PartialEq)]
pub enum ElicitationDecision {
    Accept(BTreeMap<String, ElicitationValue>),
    Decline,
    Cancel,
}

/// Mutable draft values for a form elicitation, decoupled from GPUI widgets.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ElicitationFormDraft {
    pub text_values: HashMap<String, String>,
    pub single_values: HashMap<String, String>,
    pub multi_values: HashMap<String, BTreeSet<String>>,
    pub bool_values: HashMap<String, bool>,
    /// Parent choice field keys for which the companion `"Other"` option is currently selected.
    pub other_active: HashSet<String>,
}

impl ElicitationFormDraft {
    /// Initializes draft values from field defaults.
    #[must_use]
    pub fn from_fields(fields: &[ElicitationField]) -> Self {
        let mut draft = Self::default();
        for field in fields {
            match &field.kind {
                ElicitationFieldKind::Text { default, .. } => {
                    draft
                        .text_values
                        .insert(field.key.clone(), default.clone().unwrap_or_default());
                }
                ElicitationFieldKind::SingleSelect { choices, default } => {
                    if let Some(def) = default
                        .as_ref()
                        .filter(|v| choices.iter().any(|c| &c.value == *v))
                    {
                        draft.single_values.insert(field.key.clone(), def.clone());
                    }
                }
                ElicitationFieldKind::MultiSelect {
                    choices, default, ..
                } => {
                    let valid: BTreeSet<String> = default
                        .iter()
                        .filter(|v| choices.iter().any(|c| &c.value == *v))
                        .cloned()
                        .collect();
                    draft.multi_values.insert(field.key.clone(), valid);
                }
                ElicitationFieldKind::Boolean { default } => {
                    draft.bool_values.insert(field.key.clone(), *default);
                }
                ElicitationFieldKind::Integer { default, .. } => {
                    let text = default.map_or_default(|v| v.to_string());
                    draft.text_values.insert(field.key.clone(), text);
                }
                ElicitationFieldKind::Number { default, .. } => {
                    let text = default
                        .filter(|v| v.is_finite())
                        .map_or_default(|v| v.to_string());
                    draft.text_values.insert(field.key.clone(), text);
                }
            }
        }
        draft
    }
}

fn format_hint_label(format: StringFormat) -> String {
    match format {
        StringFormat::Email => "email".to_string(),
        StringFormat::Uri => "URL".to_string(),
        StringFormat::Date => "YYYY-MM-DD".to_string(),
        StringFormat::DateTime => "ISO 8601 date-time".to_string(),
        _ => "formatted text".to_string(),
    }
}

fn non_empty_trimmed(opt: Option<&String>) -> Option<String> {
    opt.map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn convert_property(
    key: &str,
    prop: &ElicitationPropertySchema,
    required: bool,
) -> Option<ElicitationField> {
    match prop {
        ElicitationPropertySchema::String(s) => {
            let title = non_empty_trimmed(s.title.as_ref()).unwrap_or_else(|| key.to_string());
            let description = non_empty_trimmed(s.description.as_ref());
            let kind = if let Some(one_of) = s.one_of.as_ref().filter(|v| !v.is_empty()) {
                let choices = one_of
                    .iter()
                    .map(|opt| ElicitationChoice {
                        value: opt.value.clone(),
                        title: if opt.title.trim().is_empty() {
                            opt.value.clone()
                        } else {
                            opt.title.clone()
                        },
                        description: non_empty_trimmed(opt.description.as_ref()),
                    })
                    .collect();
                ElicitationFieldKind::SingleSelect {
                    choices,
                    default: s.default.clone(),
                }
            } else if let Some(values) = s.enum_values.as_ref().filter(|v| !v.is_empty()) {
                let choices = values
                    .iter()
                    .map(|val| ElicitationChoice {
                        value: val.clone(),
                        title: val.clone(),
                        description: None,
                    })
                    .collect();
                ElicitationFieldKind::SingleSelect {
                    choices,
                    default: s.default.clone(),
                }
            } else {
                ElicitationFieldKind::Text {
                    format_hint: s.format.map(format_hint_label),
                    min_length: s.min_length,
                    max_length: s.max_length,
                    default: s.default.clone(),
                }
            };
            Some(ElicitationField {
                key: key.to_string(),
                title,
                description,
                required,
                kind,
            })
        }
        ElicitationPropertySchema::Array(arr) => {
            let title = non_empty_trimmed(arr.title.as_ref()).unwrap_or_else(|| key.to_string());
            let description = non_empty_trimmed(arr.description.as_ref());
            let choices = match &arr.items {
                MultiSelectItems::String(items) => items
                    .values
                    .iter()
                    .map(|val| ElicitationChoice {
                        value: val.clone(),
                        title: val.clone(),
                        description: None,
                    })
                    .collect(),
                MultiSelectItems::Titled(items) => items
                    .options
                    .iter()
                    .map(|opt| ElicitationChoice {
                        value: opt.value.clone(),
                        title: if opt.title.trim().is_empty() {
                            opt.value.clone()
                        } else {
                            opt.title.clone()
                        },
                        description: non_empty_trimmed(opt.description.as_ref()),
                    })
                    .collect(),
                _ => return None,
            };
            Some(ElicitationField {
                key: key.to_string(),
                title,
                description,
                required,
                kind: ElicitationFieldKind::MultiSelect {
                    choices,
                    min_items: arr.min_items,
                    max_items: arr.max_items,
                    default: arr.default.clone().unwrap_or_default(),
                },
            })
        }
        ElicitationPropertySchema::Boolean(b) => Some(ElicitationField {
            key: key.to_string(),
            title: non_empty_trimmed(b.title.as_ref()).unwrap_or_else(|| key.to_string()),
            description: non_empty_trimmed(b.description.as_ref()),
            required,
            kind: ElicitationFieldKind::Boolean {
                default: b.default.unwrap_or(false),
            },
        }),
        ElicitationPropertySchema::Integer(i) => Some(ElicitationField {
            key: key.to_string(),
            title: non_empty_trimmed(i.title.as_ref()).unwrap_or_else(|| key.to_string()),
            description: non_empty_trimmed(i.description.as_ref()),
            required,
            kind: ElicitationFieldKind::Integer {
                minimum: i.minimum,
                maximum: i.maximum,
                default: i.default,
            },
        }),
        ElicitationPropertySchema::Number(n) => Some(ElicitationField {
            key: key.to_string(),
            title: non_empty_trimmed(n.title.as_ref()).unwrap_or_else(|| key.to_string()),
            description: non_empty_trimmed(n.description.as_ref()),
            required,
            kind: ElicitationFieldKind::Number {
                minimum: n.minimum.filter(|v| v.is_finite()),
                maximum: n.maximum.filter(|v| v.is_finite()),
                default: n.default.filter(|v| v.is_finite()),
            },
        }),
        // Per ACP spec, unknown property schema types must not be rendered as known controls.
        _ => None,
    }
}

fn natural_key_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    let mut ai = a.as_bytes();
    let mut bi = b.as_bytes();
    while !ai.is_empty() && !bi.is_empty() {
        let a_digit = ai[0].is_ascii_digit();
        let b_digit = bi[0].is_ascii_digit();
        if a_digit && b_digit {
            let a_end = ai
                .iter()
                .position(|c| !c.is_ascii_digit())
                .unwrap_or(ai.len());
            let b_end = bi
                .iter()
                .position(|c| !c.is_ascii_digit())
                .unwrap_or(bi.len());
            let a_num = std::str::from_utf8(&ai[..a_end])
                .ok()
                .and_then(|s| s.parse::<u128>().ok());
            let b_num = std::str::from_utf8(&bi[..b_end])
                .ok()
                .and_then(|s| s.parse::<u128>().ok());
            if let (Some(an), Some(bn)) = (a_num, b_num) {
                let ord = an.cmp(&bn);
                if ord != std::cmp::Ordering::Equal {
                    return ord;
                }
            }
            let len_ord = a_end.cmp(&b_end);
            if len_ord != std::cmp::Ordering::Equal {
                return len_ord;
            }
            ai = &ai[a_end..];
            bi = &bi[b_end..];
        } else {
            let ord = ai[0].cmp(&bi[0]);
            if ord != std::cmp::Ordering::Equal {
                return ord;
            }
            ai = &ai[1..];
            bi = &bi[1..];
        }
    }
    ai.len().cmp(&bi.len())
}

fn convert_schema_fields(schema: &ElicitationSchema) -> Option<Vec<ElicitationField>> {
    let required_list = schema.required.as_deref().unwrap_or(&[]);
    let required_set: HashSet<&str> = required_list.iter().map(String::as_str).collect();

    // Preserve explicit `required` ordering first, then append remaining keys in natural order.
    let mut ordered_keys: Vec<&str> = Vec::with_capacity(schema.properties.len());
    let mut seen: HashSet<&str> = HashSet::with_capacity(schema.properties.len());
    for req_key in required_list {
        if schema.properties.contains_key(req_key) && seen.insert(req_key.as_str()) {
            ordered_keys.push(req_key.as_str());
        }
    }
    let mut remaining: Vec<&str> = schema
        .properties
        .keys()
        .map(String::as_str)
        .filter(|k| !seen.contains(*k))
        .collect();
    remaining.sort_by(|a, b| natural_key_cmp(a, b));
    ordered_keys.extend(remaining);

    let mut fields = Vec::with_capacity(ordered_keys.len());
    for key in ordered_keys {
        let prop = schema.properties.get(key)?;
        let is_required = required_set.contains(key);
        if let Some(field) = convert_property(key, prop, is_required) {
            fields.push(field);
        } else if is_required {
            // Cannot satisfy a required field whose schema type is unsupported.
            return None;
        }
    }
    Some(fields)
}

/// Converts a protocol [`CreateElicitationRequest`] into UI-ready [`ElicitationRequestData`].
///
/// Returns `None` if the request uses an unsupported mode or a required unsupported property type.
#[must_use]
pub fn from_acp_elicitation_request(
    req: &CreateElicitationRequest,
) -> Option<ElicitationRequestData> {
    let message = req.message.trim().to_string();
    match &req.mode {
        ElicitationMode::Form(form) => {
            let fields = convert_schema_fields(&form.requested_schema)?;
            Some(ElicitationRequestData::Form {
                message,
                title: non_empty_trimmed(form.requested_schema.title.as_ref()),
                description: non_empty_trimmed(form.requested_schema.description.as_ref()),
                fields,
            })
        }
        ElicitationMode::Url(url_mode) => Some(ElicitationRequestData::Url {
            elicitation_id: url_mode.elicitation_id.0.to_string(),
            message,
            url: url_mode.url.clone(),
        }),
        _ => None,
    }
}

/// Converts a client [`ElicitationDecision`] into a protocol [`CreateElicitationResponse`].
#[must_use]
pub fn to_acp_elicitation_response(decision: ElicitationDecision) -> CreateElicitationResponse {
    match decision {
        ElicitationDecision::Accept(values) => {
            let content: BTreeMap<String, ElicitationContentValue> = values
                .into_iter()
                .map(|(k, v)| {
                    let wire = match v {
                        ElicitationValue::String(s) => ElicitationContentValue::String(s),
                        ElicitationValue::Integer(i) => ElicitationContentValue::Integer(i),
                        ElicitationValue::Number(n) => ElicitationContentValue::Number(n),
                        ElicitationValue::Boolean(b) => ElicitationContentValue::Boolean(b),
                        ElicitationValue::StringArray(arr) => {
                            ElicitationContentValue::StringArray(arr)
                        }
                    };
                    (k, wire)
                })
                .collect();
            let action = if content.is_empty() {
                ElicitationAcceptAction::new()
            } else {
                ElicitationAcceptAction::new().content(content)
            };
            CreateElicitationResponse::new(ElicitationAction::Accept(action))
        }
        ElicitationDecision::Decline => CreateElicitationResponse::new(ElicitationAction::Decline),
        ElicitationDecision::Cancel => CreateElicitationResponse::new(ElicitationAction::Cancel),
    }
}

/// Extracts the ACP `SessionId` when an elicitation request is scoped to a session.
#[must_use]
pub fn elicitation_request_session_id(req: &CreateElicitationRequest) -> Option<SessionId> {
    match req.scope() {
        ElicitationScope::Session(scope) => Some(scope.session_id.clone()),
        _ => None,
    }
}

/// Parses a serialized `CreateElicitationRequest` JSON payload (used by remote ACP forwarding).
#[must_use]
pub fn parse_elicitation_request_json(json: &str) -> Option<ElicitationRequestData> {
    let req: CreateElicitationRequest = serde_json::from_str(json).ok()?;
    from_acp_elicitation_request(&req)
}

/// Parses a serialized `CreateElicitationRequest` JSON payload along with its optional ACP
/// `SessionId` scope (used by remote ACP forwarding to attribute subagent elicitations).
#[must_use]
pub fn parse_elicitation_request_with_session_json(
    json: &str,
) -> Option<(Option<SessionId>, ElicitationRequestData)> {
    let req: CreateElicitationRequest = serde_json::from_str(json).ok()?;
    let session_id = elicitation_request_session_id(&req);
    let data = from_acp_elicitation_request(&req)?;
    Some((session_id, data))
}

/// Serializes an [`ElicitationDecision`] as a `CreateElicitationResponse` JSON payload.
pub fn serialize_elicitation_decision_json(
    decision: ElicitationDecision,
) -> Result<String, String> {
    let resp = to_acp_elicitation_response(decision);
    serde_json::to_string(&resp).map_err(|e| format!("serialize elicitation response: {e}"))
}

fn is_companion_other_field(parent: &ElicitationField, candidate: &ElicitationField) -> bool {
    if candidate.required || !matches!(candidate.kind, ElicitationFieldKind::Text { .. }) {
        return false;
    }
    let key_matches = candidate
        .key
        .strip_prefix(parent.key.as_str())
        .is_some_and(|suffix| matches!(suffix, "_other" | "-other" | "Other"));
    if key_matches {
        return true;
    }
    candidate.title.trim().eq_ignore_ascii_case("other")
        && candidate
            .description
            .as_deref()
            .is_some_and(|desc| !parent.title.is_empty() && desc.contains(&parent.title))
}

/// Consumes `fields` and groups choice fields with their optional companion `"Other"`
/// text fields without cloning any field payloads.
#[must_use]
pub fn into_grouped_elicitation_fields(
    fields: Vec<ElicitationField>,
) -> Vec<ElicitationFieldGroup> {
    let mut slots: Vec<Option<ElicitationField>> = fields.into_iter().map(Some).collect();
    let mut groups = Vec::with_capacity(slots.len());

    for idx in 0..slots.len() {
        let Some(field) = slots[idx].take() else {
            continue;
        };
        let is_choice = matches!(
            field.kind,
            ElicitationFieldKind::SingleSelect { .. } | ElicitationFieldKind::MultiSelect { .. }
        );
        let mut other_field = None;
        if is_choice {
            for slot in &mut slots {
                if slot
                    .as_ref()
                    .is_some_and(|cand| is_companion_other_field(&field, cand))
                {
                    other_field = slot.take();
                    break;
                }
            }
        }
        groups.push(ElicitationFieldGroup { field, other_field });
    }
    groups
}

/// Groups choice fields with their optional companion `"Other"` text fields so the UI
/// can render `"Other"` inline as the final option of each question instead of as a
/// separate noisy form block.
#[must_use]
pub fn group_elicitation_fields(fields: &[ElicitationField]) -> Vec<ElicitationFieldGroup> {
    into_grouped_elicitation_fields(fields.to_vec())
}

/// Returns `true` when the form should be presented one step at a time (wizard mode)
/// rather than stacked vertically all at once.
#[must_use]
pub fn should_paginate_elicitation_groups(groups: &[ElicitationFieldGroup]) -> bool {
    if groups.len() < 2 {
        return false;
    }
    groups.len() > 3
        || groups.iter().any(|g| {
            matches!(
                g.field.kind,
                ElicitationFieldKind::SingleSelect { .. }
                    | ElicitationFieldKind::MultiSelect { .. }
            )
        })
}

/// Strips a leading or trailing `(Recommended)` tag from an option label so the UI
/// can render it as a clean pill badge.
#[must_use]
pub fn split_recommended_label(label: &str) -> (&str, bool) {
    const TAG: &[u8] = b"(recommended)";
    let trimmed = label.trim();
    let bytes = trimmed.as_bytes();
    if bytes.len() > TAG.len() && bytes[..TAG.len()].eq_ignore_ascii_case(TAG) {
        let rest = trimmed[TAG.len()..].trim_start();
        if !rest.is_empty() {
            return (rest, true);
        }
    }
    let suffix_start = bytes.len().saturating_sub(TAG.len());
    if suffix_start > 0 && bytes[suffix_start..].eq_ignore_ascii_case(TAG) {
        let rest = trimmed[..suffix_start].trim_end();
        if !rest.is_empty() {
            return (rest, true);
        }
    }
    (trimmed, false)
}

/// Returns `true` if the user has provided an answer for `group`.
#[must_use]
pub fn is_elicitation_group_answered(
    group: &ElicitationFieldGroup,
    draft: &ElicitationFormDraft,
) -> bool {
    if let Some(other) = &group.other_field
        && draft.other_active.contains(&group.field.key)
        && draft
            .text_values
            .get(&other.key)
            .is_some_and(|v| !v.trim().is_empty())
    {
        return true;
    }
    match &group.field.kind {
        ElicitationFieldKind::SingleSelect { .. } => draft
            .single_values
            .get(&group.field.key)
            .is_some_and(|v| !v.is_empty()),
        ElicitationFieldKind::MultiSelect { .. } => draft
            .multi_values
            .get(&group.field.key)
            .is_some_and(|s| !s.is_empty()),
        ElicitationFieldKind::Boolean { .. } => true,
        ElicitationFieldKind::Text { .. }
        | ElicitationFieldKind::Integer { .. }
        | ElicitationFieldKind::Number { .. } => draft
            .text_values
            .get(&group.field.key)
            .is_some_and(|v| !v.trim().is_empty()),
    }
}

fn validate_text_value(
    field: &ElicitationField,
    raw: &str,
    min_length: Option<u32>,
    max_length: Option<u32>,
) -> Result<(), String> {
    let char_len = raw.chars().count();
    if let Some(min) = min_length
        && char_len < min as usize
    {
        return Err(format!(
            "“{}” must be at least {min} characters.",
            field.title
        ));
    }
    if let Some(max) = max_length
        && char_len > max as usize
    {
        return Err(format!(
            "“{}” must be at most {max} characters.",
            field.title
        ));
    }
    Ok(())
}

/// Validates grouped form draft inputs and returns either the collected values or
/// `(failing_group_index, error_message)` so a multi-step wizard can focus the failing step.
pub fn validate_and_collect_elicitation_groups(
    groups: &[ElicitationFieldGroup],
    draft: &ElicitationFormDraft,
) -> Result<BTreeMap<String, ElicitationValue>, (Option<usize>, String)> {
    let mut out = BTreeMap::new();
    for (group_ix, group) in groups.iter().enumerate() {
        let field = &group.field;
        let other_active = group.other_field.is_some() && draft.other_active.contains(&field.key);
        let mut other_non_empty = false;

        if let Some(other) = &group.other_field
            && other_active
        {
            let raw = draft.text_values.get(&other.key).map_or("", String::as_str);
            if !raw.trim().is_empty() {
                if let ElicitationFieldKind::Text {
                    min_length,
                    max_length,
                    ..
                } = other.kind
                {
                    validate_text_value(other, raw, min_length, max_length)
                        .map_err(|e| (Some(group_ix), e))?;
                }
                out.insert(other.key.clone(), ElicitationValue::String(raw.to_string()));
                other_non_empty = true;
            }
        }

        match &field.kind {
            ElicitationFieldKind::Text {
                min_length,
                max_length,
                ..
            } => {
                let raw = draft.text_values.get(&field.key).map_or("", String::as_str);
                if raw.is_empty() {
                    if field.required {
                        return Err((Some(group_ix), format!("“{}” is required.", field.title)));
                    }
                    continue;
                }
                validate_text_value(field, raw, *min_length, *max_length)
                    .map_err(|e| (Some(group_ix), e))?;
                out.insert(field.key.clone(), ElicitationValue::String(raw.to_string()));
            }
            ElicitationFieldKind::SingleSelect { .. } => {
                if other_active {
                    if !other_non_empty && field.required {
                        return Err((
                            Some(group_ix),
                            format!("Please enter a custom answer for “{}”.", field.title),
                        ));
                    }
                } else if let Some(val) = draft.single_values.get(&field.key)
                    && !val.is_empty()
                {
                    out.insert(field.key.clone(), ElicitationValue::String(val.clone()));
                } else if field.required {
                    return Err((
                        Some(group_ix),
                        format!("Please choose an option for “{}”.", field.title),
                    ));
                }
            }
            ElicitationFieldKind::MultiSelect {
                choices,
                min_items,
                max_items,
                ..
            } => {
                let selected_set = draft.multi_values.get(&field.key);
                let selected: Vec<String> = choices
                    .iter()
                    .filter(|c| selected_set.is_some_and(|set| set.contains(&c.value)))
                    .map(|c| c.value.clone())
                    .collect();
                let count = selected.len() as u64;
                if count == 0 {
                    if other_non_empty {
                        continue;
                    }
                    if field.required {
                        return Err((
                            Some(group_ix),
                            format!("Please select at least one option for “{}”.", field.title),
                        ));
                    }
                    if let Some(min) = *min_items
                        && min > 0
                    {
                        return Err((
                            Some(group_ix),
                            format!(
                                "Please select at least {min} option(s) for “{}”.",
                                field.title
                            ),
                        ));
                    }
                    continue;
                }
                if let Some(min) = *min_items
                    && count < min
                {
                    return Err((
                        Some(group_ix),
                        format!(
                            "Please select at least {min} option(s) for “{}”.",
                            field.title
                        ),
                    ));
                }
                if let Some(max) = *max_items
                    && count > max
                {
                    return Err((
                        Some(group_ix),
                        format!(
                            "Please select at most {max} option(s) for “{}”.",
                            field.title
                        ),
                    ));
                }
                out.insert(field.key.clone(), ElicitationValue::StringArray(selected));
            }
            ElicitationFieldKind::Boolean { default } => {
                let val = draft
                    .bool_values
                    .get(&field.key)
                    .copied()
                    .unwrap_or(*default);
                out.insert(field.key.clone(), ElicitationValue::Boolean(val));
            }
            ElicitationFieldKind::Integer {
                minimum, maximum, ..
            } => {
                let raw = draft.text_values.get(&field.key).map_or("", |s| s.trim());
                if raw.is_empty() {
                    if field.required {
                        return Err((Some(group_ix), format!("“{}” is required.", field.title)));
                    }
                    continue;
                }
                let parsed = raw.parse::<i64>().map_err(|_| {
                    (
                        Some(group_ix),
                        format!("“{}” must be a whole number.", field.title),
                    )
                })?;
                if let Some(min) = *minimum
                    && parsed < min
                {
                    return Err((
                        Some(group_ix),
                        format!("“{}” must be at least {min}.", field.title),
                    ));
                }
                if let Some(max) = *maximum
                    && parsed > max
                {
                    return Err((
                        Some(group_ix),
                        format!("“{}” must be at most {max}.", field.title),
                    ));
                }
                out.insert(field.key.clone(), ElicitationValue::Integer(parsed));
            }
            ElicitationFieldKind::Number {
                minimum, maximum, ..
            } => {
                let raw = draft.text_values.get(&field.key).map_or("", |s| s.trim());
                if raw.is_empty() {
                    if field.required {
                        return Err((Some(group_ix), format!("“{}” is required.", field.title)));
                    }
                    continue;
                }
                let parsed = raw
                    .parse::<f64>()
                    .ok()
                    .filter(|v| v.is_finite())
                    .ok_or_else(|| {
                        (
                            Some(group_ix),
                            format!("“{}” must be a valid number.", field.title),
                        )
                    })?;
                if let Some(min) = *minimum
                    && parsed < min
                {
                    return Err((
                        Some(group_ix),
                        format!("“{}” must be at least {min}.", field.title),
                    ));
                }
                if let Some(max) = *maximum
                    && parsed > max
                {
                    return Err((
                        Some(group_ix),
                        format!("“{}” must be at most {max}.", field.title),
                    ));
                }
                out.insert(field.key.clone(), ElicitationValue::Number(parsed));
            }
        }
    }
    Ok(out)
}

/// Validates form draft inputs against `fields` and builds the response map.
pub fn validate_and_collect_elicitation_form(
    fields: &[ElicitationField],
    draft: &ElicitationFormDraft,
) -> Result<BTreeMap<String, ElicitationValue>, String> {
    let groups = group_elicitation_fields(fields);
    validate_and_collect_elicitation_groups(&groups, draft).map_err(|(_, msg)| msg)
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_client_protocol::v1::schema::{
        BooleanPropertySchema, ElicitationFormMode, ElicitationSessionScope, ElicitationUrlMode,
        EnumOption, IntegerPropertySchema, MultiSelectPropertySchema, NumberPropertySchema,
        StringPropertySchema,
    };

    #[test]
    fn converts_form_schema_preserving_required_order_and_all_types() {
        let schema = ElicitationSchema::new()
            .title("Role setup")
            .description("Choose options")
            .property(
                "z_choice",
                StringPropertySchema::new()
                    .title("Storage")
                    .one_of(vec![
                        EnumOption::new("sqlite", "SQLite").description("Local DB"),
                        EnumOption::new("yaml", "YAML"),
                    ])
                    .default_value("sqlite"),
                true,
            )
            .property(
                "a_tags",
                MultiSelectPropertySchema::titled(vec![
                    EnumOption::new("perf", "Performance"),
                    EnumOption::new("review", "Code Review"),
                ])
                .title("Capabilities")
                .min_items(1)
                .default_value(vec!["perf".to_string()]),
                true,
            )
            .property(
                "enabled",
                BooleanPropertySchema::new()
                    .title("Auto-enable")
                    .default_value(true),
                false,
            )
            .property(
                "retries",
                IntegerPropertySchema::new()
                    .title("Retries")
                    .minimum(1)
                    .maximum(5)
                    .default_value(2),
                false,
            )
            .property(
                "ratio",
                NumberPropertySchema::new()
                    .title("Ratio")
                    .minimum(0.0)
                    .maximum(1.0),
                false,
            );

        let req = CreateElicitationRequest::new(
            ElicitationFormMode::new(ElicitationSessionScope::new("s1"), schema),
            "Configure agent role",
        );
        let data = from_acp_elicitation_request(&req).expect("should convert form");
        let ElicitationRequestData::Form {
            message,
            title,
            description,
            fields,
        } = data
        else {
            panic!("expected form");
        };
        assert_eq!(message, "Configure agent role");
        assert_eq!(title.as_deref(), Some("Role setup"));
        assert_eq!(description.as_deref(), Some("Choose options"));
        // Required keys come first in `required` order (`z_choice`, then `a_tags`).
        let keys: Vec<&str> = fields.iter().map(|f| f.key.as_str()).collect();
        assert_eq!(
            keys,
            vec!["z_choice", "a_tags", "enabled", "ratio", "retries"]
        );

        let draft = ElicitationFormDraft::from_fields(&fields);
        let collected = validate_and_collect_elicitation_form(&fields, &draft).expect("valid");
        assert_eq!(
            collected.get("z_choice"),
            Some(&ElicitationValue::String("sqlite".to_string()))
        );
        assert_eq!(
            collected.get("a_tags"),
            Some(&ElicitationValue::StringArray(vec!["perf".to_string()]))
        );
        assert_eq!(
            collected.get("enabled"),
            Some(&ElicitationValue::Boolean(true))
        );
        assert_eq!(
            collected.get("retries"),
            Some(&ElicitationValue::Integer(2))
        );
        assert!(!collected.contains_key("ratio"));
    }

    #[test]
    fn validation_catches_required_and_bounds_errors() {
        let fields = vec![
            ElicitationField {
                key: "choice".into(),
                title: "Framework".into(),
                description: None,
                required: true,
                kind: ElicitationFieldKind::SingleSelect {
                    choices: vec![ElicitationChoice {
                        value: "gpui".into(),
                        title: "GPUI".into(),
                        description: None,
                    }],
                    default: None,
                },
            },
            ElicitationField {
                key: "count".into(),
                title: "Count".into(),
                description: None,
                required: true,
                kind: ElicitationFieldKind::Integer {
                    minimum: Some(1),
                    maximum: Some(10),
                    default: None,
                },
            },
        ];

        let mut draft = ElicitationFormDraft::from_fields(&fields);
        let err = validate_and_collect_elicitation_form(&fields, &draft)
            .expect_err("missing required choice should fail");
        assert!(err.contains("Framework"));

        draft.single_values.insert("choice".into(), "gpui".into());
        draft.text_values.insert("count".into(), "99".into());
        let err = validate_and_collect_elicitation_form(&fields, &draft)
            .expect_err("out-of-range integer should fail");
        assert!(err.contains("at most 10"));

        draft.text_values.insert("count".into(), "5".into());
        let collected = validate_and_collect_elicitation_form(&fields, &draft).expect("valid form");
        assert_eq!(collected.get("count"), Some(&ElicitationValue::Integer(5)));
    }

    #[test]
    fn converts_url_elicitation_and_response_roundtrip() {
        let req = CreateElicitationRequest::new(
            ElicitationUrlMode::new(
                ElicitationSessionScope::new("s1"),
                "elic_42",
                "https://example.com/oauth",
            ),
            "Sign in via browser",
        );
        let json = serde_json::to_string(&req).expect("serialize request");
        let parsed = parse_elicitation_request_json(&json).expect("url elicitation");
        assert_eq!(
            parsed,
            ElicitationRequestData::Url {
                elicitation_id: "elic_42".into(),
                message: "Sign in via browser".into(),
                url: "https://example.com/oauth".into(),
            }
        );

        let resp_json = serialize_elicitation_decision_json(ElicitationDecision::Accept(
            BTreeMap::from([("ok".into(), ElicitationValue::Boolean(true))]),
        ))
        .expect("serialize response");
        let decoded: CreateElicitationResponse =
            serde_json::from_str(&resp_json).expect("deserialize response");
        assert!(matches!(decoded.action, ElicitationAction::Accept(_)));

        let declined = to_acp_elicitation_response(ElicitationDecision::Decline);
        assert!(matches!(declined.action, ElicitationAction::Decline));
    }

    #[test]
    fn groups_companion_other_fields_and_strips_recommended() {
        let schema = ElicitationSchema::new()
            .property(
                "q1",
                StringPropertySchema::new()
                    .title("Что должно входить в Роль?")
                    .enum_values(vec![
                        "(Recommended) Название + промпт".into(),
                        "Только промпт".into(),
                    ]),
                false,
            )
            .property(
                "q1_other",
                StringPropertySchema::new()
                    .title("Other")
                    .description("Optional free-form answer to: Что должно входить в Роль?"),
                false,
            )
            .property(
                "q2",
                StringPropertySchema::new()
                    .title("Где выбирать роль?")
                    .enum_values(vec!["В пикере (Recommended)".into(), "В настройках".into()]),
                false,
            )
            .property(
                "q2_other",
                StringPropertySchema::new()
                    .title("Other")
                    .description("Optional free-form answer to: Где выбирать роль?"),
                false,
            );

        let req = CreateElicitationRequest::new(
            ElicitationFormMode::new(ElicitationSessionScope::new("s1"), schema),
            "The agent has 2 questions.",
        );
        let ElicitationRequestData::Form { fields, .. } =
            from_acp_elicitation_request(&req).expect("form")
        else {
            panic!("expected form");
        };
        let groups = group_elicitation_fields(&fields);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].field.key, "q1");
        assert_eq!(
            groups[0].other_field.as_ref().map(|f| f.key.as_str()),
            Some("q1_other")
        );
        assert_eq!(groups[1].field.key, "q2");
        assert_eq!(
            groups[1].other_field.as_ref().map(|f| f.key.as_str()),
            Some("q2_other")
        );
        assert!(should_paginate_elicitation_groups(&groups));

        assert_eq!(
            split_recommended_label("(Recommended) Название + промпт"),
            ("Название + промпт", true)
        );
        assert_eq!(
            split_recommended_label("В пикере (Recommended)"),
            ("В пикере", true)
        );
        assert_eq!(
            split_recommended_label("Только промпт"),
            ("Только промпт", false)
        );
        // Regression test: multibyte Cyrillic strings whose `len - TAG.len()` lands mid-char.
        let cyrillic =
            "Полный пресет: название + промпт + аватарка + привязка к конкретному агенту/профилю";
        assert_eq!(split_recommended_label(cyrillic), (cyrillic, false));

        // Selecting Other on q1 and a regular choice on q2 submits only q1_other + q2.
        let mut draft = ElicitationFormDraft::from_fields(&fields);
        draft.other_active.insert("q1".into());
        draft
            .text_values
            .insert("q1_other".into(), "Свой вариант".into());
        draft
            .single_values
            .insert("q2".into(), "В пикере (Recommended)".into());
        let collected = validate_and_collect_elicitation_groups(&groups, &draft).expect("valid");
        assert!(!collected.contains_key("q1"));
        assert_eq!(
            collected.get("q1_other"),
            Some(&ElicitationValue::String("Свой вариант".into()))
        );
        assert_eq!(
            collected.get("q2"),
            Some(&ElicitationValue::String("В пикере (Recommended)".into()))
        );
        assert!(!collected.contains_key("q2_other"));
    }
}
