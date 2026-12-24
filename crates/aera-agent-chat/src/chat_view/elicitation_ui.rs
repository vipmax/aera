use std::collections::{BTreeMap, HashMap};

use aera_ui::{SubmitPrompt, TextInput};
use gpui::{
    AnyElement, Context, CursorStyle, Entity, Focusable as _, FontWeight, InteractiveElement,
    IntoElement, MouseButton, ParentElement, SharedString, Styled, Subscription, Window, div,
    prelude::*, px,
};

use super::ChatView;
use crate::elicitation::{
    ElicitationDecision, ElicitationField, ElicitationFieldGroup, ElicitationFieldKind,
    ElicitationFormDraft, ElicitationRequestData, into_grouped_elicitation_fields,
    is_elicitation_group_answered, should_paginate_elicitation_groups, split_recommended_label,
    validate_and_collect_elicitation_groups,
};

struct CachedChoiceLabels {
    clean_title: SharedString,
    is_recommended: bool,
    description: Option<SharedString>,
}

struct CachedGroupLabels {
    title: SharedString,
    description: Option<SharedString>,
    choices: Vec<CachedChoiceLabels>,
}

impl CachedGroupLabels {
    fn from_group(group: &ElicitationFieldGroup) -> Self {
        let choices = match &group.field.kind {
            ElicitationFieldKind::SingleSelect { choices, .. }
            | ElicitationFieldKind::MultiSelect { choices, .. } => choices
                .iter()
                .map(|c| {
                    let (clean, is_recommended) = split_recommended_label(&c.title);
                    CachedChoiceLabels {
                        clean_title: SharedString::from(clean.to_string()),
                        is_recommended,
                        description: c
                            .description
                            .as_ref()
                            .map(|d| SharedString::from(d.clone())),
                    }
                })
                .collect(),
            _ => Vec::new(),
        };
        Self {
            title: SharedString::from(group.field.title.clone()),
            description: group
                .field
                .description
                .as_ref()
                .map(|d| SharedString::from(d.clone())),
            choices,
        }
    }
}

enum PendingElicitationBody {
    Form {
        message: SharedString,
        title: Option<SharedString>,
        description: Option<SharedString>,
        groups: Vec<ElicitationFieldGroup>,
        labels: Vec<CachedGroupLabels>,
    },
    Url {
        elicitation_id: String,
        message: SharedString,
        url: SharedString,
    },
}

pub(crate) struct PendingElicitation {
    body: PendingElicitationBody,
    pub(crate) paginated: bool,
    pub(crate) current_step: usize,
    pub(crate) draft: ElicitationFormDraft,
    pub(crate) text_inputs: HashMap<String, Entity<TextInput>>,
    pub(crate) validation_error: Option<SharedString>,
    pub(crate) reply: async_channel::Sender<ElicitationDecision>,
    pub(crate) _subscriptions: Vec<Subscription>,
}

fn is_generic_question_count_message(message: &str) -> bool {
    let trimmed = message.trim();
    trimmed.starts_with("The agent has ")
        && (trimmed.ends_with(" question.") || trimmed.ends_with(" questions."))
}

impl PendingElicitation {
    #[must_use]
    pub(crate) fn url_elicitation_id(&self) -> Option<&str> {
        match &self.body {
            PendingElicitationBody::Url { elicitation_id, .. } => Some(elicitation_id.as_str()),
            PendingElicitationBody::Form { .. } => None,
        }
    }

    pub(crate) fn message_text(&self) -> &str {
        match &self.body {
            PendingElicitationBody::Form { message, .. }
            | PendingElicitationBody::Url { message, .. } => message.as_ref(),
        }
    }

    #[must_use]
    pub(crate) fn groups(&self) -> &[ElicitationFieldGroup] {
        match &self.body {
            PendingElicitationBody::Form { groups, .. } => groups,
            PendingElicitationBody::Url { .. } => &[],
        }
    }

    fn register_text_input(
        field: &ElicitationField,
        placeholder: String,
        parent_choice_key: Option<String>,
        draft: &ElicitationFormDraft,
        text_inputs: &mut HashMap<String, Entity<TextInput>>,
        subscriptions: &mut Vec<Subscription>,
        cx: &mut Context<ChatView>,
    ) {
        let initial = draft.text_values.get(&field.key).map_or("", String::as_str);
        let input = cx.new(|cx| {
            let mut ti = TextInput::new(placeholder, cx).with_compact(true);
            if !initial.is_empty() {
                ti.set_value(initial, cx);
            }
            ti
        });
        let key_for_observe = field.key.clone();
        subscriptions.push(cx.subscribe(&input, |this, _, _ev: &SubmitPrompt, cx| {
            this.handle_elicitation_input_submit(cx);
        }));
        subscriptions.push(cx.observe(&input, move |this, entity, cx| {
            let Some(elicit) = this.queue.pending_elicitation.as_mut() else {
                return;
            };
            // Guard against TextInput caret-blink notifications (500ms) when text did not change:
            // avoids both heap allocations and full ChatView re-renders while idle.
            let current_val = entity.read(cx).value();
            if elicit
                .draft
                .text_values
                .get(&key_for_observe)
                .map(String::as_str)
                == Some(current_val)
            {
                return;
            }
            let non_empty = !current_val.trim().is_empty();
            if let Some(slot) = elicit.draft.text_values.get_mut(&key_for_observe) {
                slot.clear();
                slot.push_str(current_val);
            } else {
                elicit
                    .draft
                    .text_values
                    .insert(key_for_observe.clone(), current_val.to_string());
            }
            if let Some(parent_key) = &parent_choice_key
                && non_empty
                && !elicit.draft.other_active.contains(parent_key)
            {
                elicit.draft.other_active.insert(parent_key.clone());
            }
            if elicit.validation_error.take().is_some() {
                this.remeasure_permission_rows();
            }
            cx.notify();
        }));
        text_inputs.insert(field.key.clone(), input);
    }

    pub(crate) fn new(
        request: ElicitationRequestData,
        reply: async_channel::Sender<ElicitationDecision>,
        cx: &mut Context<ChatView>,
    ) -> Self {
        let mut draft = ElicitationFormDraft::default();
        let mut text_inputs = HashMap::new();
        let mut subscriptions = Vec::new();
        let mut paginated = false;

        let body = match request {
            ElicitationRequestData::Form {
                message,
                title,
                description,
                fields,
            } => {
                draft = ElicitationFormDraft::from_fields(&fields);
                let groups = into_grouped_elicitation_fields(fields);
                paginated = should_paginate_elicitation_groups(&groups);
                for group in &groups {
                    let placeholder = match &group.field.kind {
                        ElicitationFieldKind::Text { format_hint, .. } => {
                            if let Some(hint) = format_hint {
                                format!("Enter {hint}…")
                            } else {
                                format!("Enter {}…", group.field.title)
                            }
                        }
                        ElicitationFieldKind::Integer {
                            minimum, maximum, ..
                        } => match (minimum, maximum) {
                            (Some(min), Some(max)) => format!("Integer ({min}..={max})"),
                            (Some(min), None) => format!("Integer (≥ {min})"),
                            (None, Some(max)) => format!("Integer (≤ {max})"),
                            (None, None) => "Enter whole number…".to_string(),
                        },
                        ElicitationFieldKind::Number {
                            minimum, maximum, ..
                        } => match (minimum, maximum) {
                            (Some(min), Some(max)) => format!("Number ({min}..={max})"),
                            (Some(min), None) => format!("Number (≥ {min})"),
                            (None, Some(max)) => format!("Number (≤ {max})"),
                            (None, None) => "Enter number…".to_string(),
                        },
                        ElicitationFieldKind::SingleSelect { .. }
                        | ElicitationFieldKind::MultiSelect { .. }
                        | ElicitationFieldKind::Boolean { .. } => String::new(),
                    };
                    if !placeholder.is_empty() {
                        Self::register_text_input(
                            &group.field,
                            placeholder,
                            None,
                            &draft,
                            &mut text_inputs,
                            &mut subscriptions,
                            cx,
                        );
                    }
                    if let Some(other) = &group.other_field {
                        Self::register_text_input(
                            other,
                            "Type your own answer…".to_string(),
                            Some(group.field.key.clone()),
                            &draft,
                            &mut text_inputs,
                            &mut subscriptions,
                            cx,
                        );
                    }
                }
                let labels = groups.iter().map(CachedGroupLabels::from_group).collect();
                PendingElicitationBody::Form {
                    message: SharedString::from(message),
                    title: title.map(SharedString::from),
                    description: description.map(SharedString::from),
                    groups,
                    labels,
                }
            }
            ElicitationRequestData::Url {
                elicitation_id,
                message,
                url,
            } => PendingElicitationBody::Url {
                elicitation_id,
                message: SharedString::from(message),
                url: SharedString::from(url),
            },
        };

        Self {
            body,
            paginated,
            current_step: 0,
            draft,
            text_inputs,
            validation_error: None,
            reply,
            _subscriptions: subscriptions,
        }
    }

    fn sync_text_inputs(&mut self, cx: &gpui::App) {
        for (key, input) in &self.text_inputs {
            let val = input.read(cx).value();
            if let Some(slot) = self.draft.text_values.get_mut(key) {
                if slot.as_str() != val {
                    slot.clear();
                    slot.push_str(val);
                }
            } else {
                self.draft.text_values.insert(key.clone(), val.to_string());
            }
        }
    }
}

impl ChatView {
    pub fn has_pending_elicitation(&self) -> bool {
        self.queue.pending_elicitation.is_some()
    }

    pub fn select_elicitation_single(
        &mut self,
        key: String,
        value: String,
        cx: &mut Context<Self>,
    ) {
        if let Some(elicit) = self.queue.pending_elicitation.as_mut() {
            let had_other = elicit.draft.other_active.remove(&key);
            let same_val = elicit
                .draft
                .single_values
                .get(&key)
                .is_some_and(|prev| prev == &value);
            let cleared_err = elicit.validation_error.take().is_some();
            if same_val && !had_other && !cleared_err {
                return;
            }
            if !same_val {
                elicit.draft.single_values.insert(key, value);
            }
            if had_other || cleared_err {
                self.remeasure_permission_rows();
            }
            cx.notify();
        }
    }

    pub fn activate_elicitation_other(
        &mut self,
        parent_key: String,
        other_key: &str,
        is_multi: bool,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        let Some(elicit) = self.queue.pending_elicitation.as_mut() else {
            return;
        };
        let (layout_changed, input_to_focus) = if is_multi {
            if elicit.draft.other_active.remove(&parent_key) {
                (true, None)
            } else {
                elicit.draft.other_active.insert(parent_key);
                (true, elicit.text_inputs.get(other_key).cloned())
            }
        } else {
            let removed_choice = elicit.draft.single_values.remove(&parent_key).is_some();
            let newly_activated = elicit.draft.other_active.insert(parent_key);
            let input = elicit.text_inputs.get(other_key).cloned();
            (newly_activated || removed_choice, input)
        };
        let cleared_err = elicit.validation_error.take().is_some();
        if let (Some(window), Some(input)) = (window, input_to_focus) {
            let focus = input.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
        }
        if layout_changed || cleared_err {
            self.remeasure_permission_rows();
            cx.notify();
        }
    }

    pub fn toggle_elicitation_multi(&mut self, key: String, value: String, cx: &mut Context<Self>) {
        if let Some(elicit) = self.queue.pending_elicitation.as_mut() {
            let set = elicit.draft.multi_values.entry(key).or_default();
            if !set.remove(&value) {
                set.insert(value);
            }
            if elicit.validation_error.take().is_some() {
                self.remeasure_permission_rows();
            }
            cx.notify();
        }
    }

    pub fn set_elicitation_bool(&mut self, key: String, value: bool, cx: &mut Context<Self>) {
        if let Some(elicit) = self.queue.pending_elicitation.as_mut() {
            let changed = elicit.draft.bool_values.insert(key, value) != Some(value);
            let cleared_err = elicit.validation_error.take().is_some();
            if !changed && !cleared_err {
                return;
            }
            if cleared_err {
                self.remeasure_permission_rows();
            }
            cx.notify();
        }
    }

    pub fn set_elicitation_step(&mut self, step: usize, cx: &mut Context<Self>) {
        if let Some(elicit) = self.queue.pending_elicitation.as_mut() {
            let total = elicit.groups().len();
            if total == 0 {
                return;
            }
            elicit.sync_text_inputs(cx);
            let clamped = step.min(total - 1);
            if elicit.current_step != clamped || elicit.validation_error.is_some() {
                elicit.current_step = clamped;
                elicit.validation_error = None;
                self.remeasure_permission_rows();
                cx.notify();
            }
        }
    }

    pub fn next_elicitation_step(&mut self, cx: &mut Context<Self>) {
        if let Some(elicit) = self.queue.pending_elicitation.as_ref()
            && elicit.current_step + 1 < elicit.groups().len()
        {
            self.set_elicitation_step(elicit.current_step + 1, cx);
        }
    }

    pub fn prev_elicitation_step(&mut self, cx: &mut Context<Self>) {
        if let Some(elicit) = self.queue.pending_elicitation.as_ref()
            && elicit.current_step > 0
        {
            self.set_elicitation_step(elicit.current_step - 1, cx);
        }
    }

    fn handle_elicitation_input_submit(&mut self, cx: &mut Context<Self>) {
        let should_advance = self
            .queue
            .pending_elicitation
            .as_ref()
            .is_some_and(|e| e.paginated && e.current_step + 1 < e.groups().len());
        if should_advance {
            self.next_elicitation_step(cx);
        } else {
            self.submit_elicitation(cx);
        }
    }

    pub fn submit_elicitation(&mut self, cx: &mut Context<Self>) {
        let Some(elicit) = self.queue.pending_elicitation.as_mut() else {
            return;
        };
        let decision = match &elicit.body {
            PendingElicitationBody::Form { .. } => {
                elicit.sync_text_inputs(cx);
                let result =
                    validate_and_collect_elicitation_groups(elicit.groups(), &elicit.draft);
                match result {
                    Ok(values) => ElicitationDecision::Accept(values),
                    Err((failing_step, err)) => {
                        if elicit.paginated
                            && let Some(step) = failing_step
                            && step < elicit.groups().len()
                        {
                            elicit.current_step = step;
                        }
                        elicit.validation_error = Some(SharedString::from(err));
                        self.remeasure_permission_rows();
                        cx.notify();
                        return;
                    }
                }
            }
            PendingElicitationBody::Url { .. } => ElicitationDecision::Accept(BTreeMap::new()),
        };
        self.respond_elicitation(decision, cx);
    }

    pub fn respond_elicitation(&mut self, decision: ElicitationDecision, cx: &mut Context<Self>) {
        if let Some(elicit) = self.queue.pending_elicitation.take() {
            let _ = elicit.reply.try_send(decision);
            self.sync_input_placeholder(cx);
            self.remeasure_permission_rows();
            let _ = self.dispatch_next_queued_if_ready(cx);
            if let Some(ref role) = self.subagent_role {
                let sid = role.session_id.clone();
                let root = role.root_chat.clone();
                cx.defer(move |cx| {
                    let _ = root.update(cx, |root_view, cx| {
                        root_view.sync_subagent_approval_state(&sid, cx);
                    });
                });
            }
            cx.notify();
        }
    }

    fn render_elicitation_step_bar(
        &self,
        elicit: &PendingElicitation,
        current_step: usize,
        answered_count: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = &self.theme;
        let groups = elicit.groups();
        let total_steps = groups.len();
        let accent = t.accent;
        let accent_fg = t.accent_fg;
        let accent_tint = t.accent_tint_bg;
        let control = t.control;
        let muted = t.muted;
        let hover_bg = t.hover;

        div()
            .w_full()
            .min_w_0()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(4.))
                    .children((0..total_steps).map(|step_ix| {
                        let is_active = step_ix == current_step;
                        let is_done =
                            is_elicitation_group_answered(&groups[step_ix], &elicit.draft);
                        let (bg, fg, pill_hover) = if is_active {
                            (accent, accent_fg, accent)
                        } else if is_done {
                            (accent_tint, accent, accent_tint)
                        } else {
                            (control, muted, hover_bg)
                        };
                        let label = if is_done && !is_active {
                            format!("{} ✓", step_ix + 1)
                        } else {
                            format!("{}", step_ix + 1)
                        };
                        div()
                            .id(("elicit-step-pill", step_ix))
                            .h(px(22.))
                            .min_w(px(26.))
                            .px(px(8.))
                            .rounded(px(6.))
                            .bg(bg)
                            .text_color(fg)
                            .text_size(aera_ui::rem_px(11.))
                            .font_weight(if is_active || is_done {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::MEDIUM
                            })
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(move |s| s.bg(pill_hover))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.set_elicitation_step(step_ix, cx);
                                }),
                            )
                            .child(label)
                    })),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .text_size(aera_ui::rem_px(11.))
                    .text_color(t.dim)
                    .child(format!("{answered_count}/{total_steps} answered")),
            )
            .into_any_element()
    }

    fn render_elicitation_footer(
        &self,
        is_paginated: bool,
        current_step: usize,
        is_last_step: bool,
        all_answered: bool,
        submit_label: &'static str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = &self.theme;
        let accent = t.accent;
        let accent_fg = t.accent_fg;
        let accent_hover = t.accent_hover;
        let accent_tint = t.accent_tint_bg;
        let control = t.control;
        let hover_bg = t.hover;
        let danger_bg = t.danger_bg;
        let danger_fg = t.danger;

        div()
            .w_full()
            .min_w_0()
            .pt(px(9.))
            .border_t_1()
            .border_color(t.border.opacity(0.6))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .when(is_paginated && current_step > 0, |d| {
                        d.child(
                            div()
                                .id("elicit-back")
                                .px(px(10.))
                                .py(px(5.5))
                                .rounded(px(6.))
                                .bg(control)
                                .text_color(t.fg)
                                .text_size(aera_ui::rem_px(12.))
                                .font_weight(FontWeight::MEDIUM)
                                .cursor_pointer()
                                .hover(move |s| s.bg(hover_bg))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.prev_elicitation_step(cx);
                                    }),
                                )
                                .child("← Back"),
                        )
                    })
                    .when(!is_last_step, |d| {
                        d.child(
                            div()
                                .id("elicit-next")
                                .px(px(12.))
                                .py(px(5.5))
                                .rounded(px(6.))
                                .bg(accent)
                                .text_color(accent_fg)
                                .text_size(aera_ui::rem_px(12.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .cursor_pointer()
                                .hover(move |s| s.bg(accent_hover))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.next_elicitation_step(cx);
                                    }),
                                )
                                .child("Next →"),
                        )
                    })
                    .when(is_last_step || all_answered, |d| {
                        let primary = is_last_step;
                        d.child(
                            div()
                                .id("elicit-submit")
                                .px(px(12.))
                                .py(px(5.5))
                                .rounded(px(6.))
                                .bg(if primary { accent } else { accent_tint })
                                .text_color(if primary { accent_fg } else { accent })
                                .text_size(aera_ui::rem_px(12.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .cursor_pointer()
                                .hover(move |s| {
                                    s.bg(if primary { accent_hover } else { accent_tint })
                                })
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.submit_elicitation(cx);
                                    }),
                                )
                                .child(submit_label),
                        )
                    }),
            )
            .child(
                div()
                    .id("elicit-decline")
                    .px(px(10.))
                    .py(px(5.5))
                    .rounded(px(6.))
                    .bg(control)
                    .text_color(t.muted)
                    .text_size(aera_ui::rem_px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .cursor_pointer()
                    .hover(move |s| s.bg(danger_bg).text_color(danger_fg))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            this.respond_elicitation(ElicitationDecision::Decline, cx);
                        }),
                    )
                    .child("Decline"),
            )
            .into_any_element()
    }

    pub(crate) fn render_elicitation_card(
        &self,
        elicit: &PendingElicitation,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let t = &self.theme;
        let danger_bg = t.danger_bg;
        let danger_fg = t.danger;
        let accent = t.accent;
        let control = t.control;
        let hover_bg = t.hover;
        let muted = t.muted;

        let groups = elicit.groups();
        let total_steps = groups.len();
        let current_step = elicit.current_step.min(total_steps.saturating_sub(1));
        let is_paginated = elicit.paginated && total_steps > 1;
        let is_last_step = !is_paginated || current_step + 1 >= total_steps;

        let (header_label, badge_label, message, description, submit_label) = match &elicit.body {
            PendingElicitationBody::Form {
                message,
                title,
                description,
                ..
            } => {
                let hdr = if is_paginated {
                    SharedString::from(format!("Question {} of {total_steps}", current_step + 1))
                } else {
                    SharedString::from("Input Required")
                };
                (
                    hdr,
                    title.clone(),
                    message.clone(),
                    description.clone(),
                    "Submit",
                )
            }
            PendingElicitationBody::Url { message, .. } => (
                SharedString::from("Action Required"),
                Some(SharedString::from("URL")),
                message.clone(),
                None,
                "Continue",
            ),
        };

        let show_message = !(message.is_empty()
            || (is_paginated && is_generic_question_count_message(message.as_ref())));

        let answered_count = groups
            .iter()
            .filter(|g| is_elicitation_group_answered(g, &elicit.draft))
            .count();
        let all_answered = total_steps > 0 && answered_count == total_steps;

        let step_bar = is_paginated
            .then(|| self.render_elicitation_step_bar(elicit, current_step, answered_count, cx));

        let body: AnyElement = match &elicit.body {
            PendingElicitationBody::Form { groups, labels, .. } => {
                if is_paginated {
                    if let (Some(group), Some(group_labels)) =
                        (groups.get(current_step), labels.get(current_step))
                    {
                        self.render_elicitation_group(current_step, group, group_labels, elicit, cx)
                    } else {
                        div().into_any_element()
                    }
                } else {
                    div()
                        .w_full()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(12.))
                        .children(groups.iter().zip(labels.iter()).enumerate().map(
                            |(ix, (group, group_labels))| {
                                self.render_elicitation_group(ix, group, group_labels, elicit, cx)
                            },
                        ))
                        .into_any_element()
                }
            }
            PendingElicitationBody::Url { url, .. } => {
                let url_display = url.clone();
                let url_to_open = url.clone();
                div()
                    .w_full()
                    .px(px(10.))
                    .py(px(8.))
                    .rounded(px(7.))
                    .bg(t.bg)
                    .border_1()
                    .border_color(t.border)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .font(aera_ui::monospace_font())
                            .text_size(aera_ui::rem_px(11.5))
                            .text_color(muted)
                            .truncate()
                            .child(url_display),
                    )
                    .child(
                        div()
                            .id("elicit-open-url")
                            .px(px(10.))
                            .py(px(4.))
                            .rounded(px(6.))
                            .bg(control)
                            .text_size(aera_ui::rem_px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.fg)
                            .flex_shrink_0()
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover_bg))
                            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                cx.stop_propagation();
                                cx.open_url(url_to_open.as_ref());
                            })
                            .child("Open Link"),
                    )
                    .into_any_element()
            }
        };

        div()
            .id("elicitation-card")
            .debug_selector(|| "elicitation-card".to_string())
            .w_full()
            .min_w_0()
            .rounded(px(12.))
            .bg(t.surface)
            .px(px(15.))
            .py(px(13.))
            .flex()
            .flex_col()
            .gap(px(11.))
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(7.))
                            .child(
                                div()
                                    .w(px(6.))
                                    .h(px(6.))
                                    .flex_shrink_0()
                                    .rounded_full()
                                    .bg(accent),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(aera_ui::rem_px(11.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(muted)
                                    .child(header_label),
                            )
                            .when_some(badge_label, |d, badge| {
                                d.child(
                                    div()
                                        .min_w_0()
                                        .px(px(6.))
                                        .py(px(1.))
                                        .rounded(px(4.))
                                        .bg(control)
                                        .text_size(aera_ui::rem_px(10.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.dim)
                                        .truncate()
                                        .child(badge),
                                )
                            }),
                    )
                    .child(
                        div()
                            .id("elicit-cancel")
                            .flex_shrink_0()
                            .px(px(8.))
                            .py(px(2.))
                            .rounded(px(5.))
                            .text_size(aera_ui::rem_px(11.5))
                            .text_color(t.dim)
                            .cursor_pointer()
                            .hover(move |s| s.bg(danger_bg).text_color(danger_fg))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.respond_elicitation(ElicitationDecision::Cancel, cx);
                                }),
                            )
                            .child("Cancel"),
                    ),
            )
            .when_some(step_bar, gpui::ParentElement::child)
            .when(show_message, |d| {
                d.child(
                    div()
                        .w_full()
                        .min_w_0()
                        .text_size(aera_ui::rem_px(13.))
                        .line_height(aera_ui::rem_px(18.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.fg)
                        .child(message),
                )
            })
            .when_some(description, |d, desc| {
                d.child(
                    div()
                        .w_full()
                        .min_w_0()
                        .text_size(aera_ui::rem_px(11.5))
                        .line_height(aera_ui::rem_px(16.))
                        .text_color(muted)
                        .child(desc),
                )
            })
            .child(body)
            .when_some(elicit.validation_error.as_ref(), |d, err| {
                d.child(
                    div()
                        .w_full()
                        .min_w_0()
                        .px(px(9.))
                        .py(px(6.))
                        .rounded(px(6.))
                        .bg(danger_bg)
                        .text_size(aera_ui::rem_px(11.5))
                        .text_color(danger_fg)
                        .child(err.clone()),
                )
            })
            .child(self.render_elicitation_footer(
                is_paginated,
                current_step,
                is_last_step,
                all_answered,
                submit_label,
                cx,
            ))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
    }

    fn render_selection_indicator(&self, is_multi: bool, is_selected: bool) -> AnyElement {
        let t = &self.theme;
        if is_multi {
            div()
                .mt(px(2.))
                .w(px(15.))
                .h(px(15.))
                .flex_shrink_0()
                .rounded(px(4.))
                .border_1()
                .border_color(if is_selected { t.accent } else { t.dim })
                .when(is_selected, |d| d.bg(t.accent))
                .flex()
                .items_center()
                .justify_center()
                .when(is_selected, |d| {
                    d.child(
                        div()
                            .text_size(aera_ui::rem_px(10.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(t.accent_fg)
                            .child("✓"),
                    )
                })
                .into_any_element()
        } else {
            div()
                .mt(px(2.))
                .w(px(15.))
                .h(px(15.))
                .flex_shrink_0()
                .rounded_full()
                .border_1()
                .border_color(if is_selected { t.accent } else { t.dim })
                .flex()
                .items_center()
                .justify_center()
                .when(is_selected, |d| {
                    d.child(div().w(px(7.)).h(px(7.)).rounded_full().bg(t.accent))
                })
                .into_any_element()
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_choice_option_row(
        &self,
        id_prefix: &'static str,
        row_id: usize,
        field_key: &str,
        choice_value: &str,
        labels: &CachedChoiceLabels,
        is_multi: bool,
        is_selected: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = &self.theme;
        let accent = t.accent;
        let accent_tint = t.accent_tint_bg;
        let row_bg = if is_selected { accent_tint } else { t.control };
        let row_hover = if is_selected { accent_tint } else { t.hover };
        let key = field_key.to_string();
        let val = choice_value.to_string();

        div()
            .id((id_prefix, row_id))
            .w_full()
            .min_w_0()
            .px(px(10.))
            .py(px(8.))
            .rounded(px(8.))
            .bg(row_bg)
            .border_1()
            .border_color(if is_selected {
                accent.opacity(0.65)
            } else {
                gpui::transparent_black()
            })
            .cursor_pointer()
            .hover(move |s| s.bg(row_hover))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    if is_multi {
                        this.toggle_elicitation_multi(key.clone(), val.clone(), cx);
                    } else {
                        this.select_elicitation_single(key.clone(), val.clone(), cx);
                    }
                }),
            )
            .flex()
            .items_start()
            .gap(px(9.))
            .child(self.render_selection_indicator(is_multi, is_selected))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .flex()
                            .items_start()
                            .justify_between()
                            .gap(px(8.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(aera_ui::rem_px(12.5))
                                    .line_height(aera_ui::rem_px(18.))
                                    .font_weight(if is_selected {
                                        FontWeight::MEDIUM
                                    } else {
                                        FontWeight::NORMAL
                                    })
                                    .text_color(t.text)
                                    .child(labels.clean_title.clone()),
                            )
                            .when(labels.is_recommended, |d| {
                                d.child(
                                    div()
                                        .flex_shrink_0()
                                        .px(px(6.))
                                        .py(px(1.5))
                                        .rounded(px(4.))
                                        .bg(accent_tint)
                                        .text_size(aera_ui::rem_px(10.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(accent)
                                        .child("Recommended"),
                                )
                            }),
                    )
                    .when_some(labels.description.as_ref(), |d, desc| {
                        d.child(
                            div()
                                .w_full()
                                .min_w_0()
                                .text_size(aera_ui::rem_px(11.))
                                .line_height(aera_ui::rem_px(15.5))
                                .text_color(t.muted)
                                .child(desc.clone()),
                        )
                    }),
            )
            .into_any_element()
    }

    fn render_other_option_row(
        &self,
        group_ix: usize,
        parent_field: &ElicitationField,
        other: &ElicitationField,
        elicit: &PendingElicitation,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = &self.theme;
        let is_multi = matches!(parent_field.kind, ElicitationFieldKind::MultiSelect { .. });
        let is_selected = elicit.draft.other_active.contains(&parent_field.key);
        let parent_key = parent_field.key.clone();
        let other_key = other.key.clone();
        let row_bg = if is_selected {
            t.accent_tint_bg
        } else {
            t.control
        };
        let row_hover = if is_selected {
            t.accent_tint_bg
        } else {
            t.hover
        };
        let input_opt = elicit.text_inputs.get(&other.key).cloned();
        let input_for_focus = input_opt.clone();

        div()
            .id(("elicit-other-opt", group_ix))
            .w_full()
            .min_w_0()
            .px(px(10.))
            .py(px(8.))
            .rounded(px(8.))
            .bg(row_bg)
            .border_1()
            .border_color(if is_selected {
                t.accent.opacity(0.65)
            } else {
                gpui::transparent_black()
            })
            .cursor_pointer()
            .hover(move |s| s.bg(row_hover))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.activate_elicitation_other(
                        parent_key.clone(),
                        &other_key,
                        is_multi,
                        Some(window),
                        cx,
                    );
                }),
            )
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(9.))
                    .child(self.render_selection_indicator(is_multi, is_selected))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(aera_ui::rem_px(12.5))
                            .font_weight(if is_selected {
                                FontWeight::MEDIUM
                            } else {
                                FontWeight::NORMAL
                            })
                            .text_color(if is_selected { t.fg } else { t.muted })
                            .child("Other (custom answer)"),
                    ),
            )
            .when(is_selected, |d| {
                d.when_some(input_opt, |d, input| {
                    d.child(
                        div()
                            .id(("elicit-other-input-box", group_ix))
                            .w_full()
                            .min_w_0()
                            .px(px(9.))
                            .py(px(6.))
                            .rounded(px(6.))
                            .bg(t.bg)
                            .border_1()
                            .border_color(t.border)
                            .cursor(CursorStyle::IBeam)
                            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                                cx.stop_propagation();
                                if let Some(inp) = input_for_focus.as_ref() {
                                    let focus = inp.read(cx).focus_handle(cx);
                                    window.focus(&focus, cx);
                                }
                            })
                            .child(input),
                    )
                })
            })
            .into_any_element()
    }

    fn render_elicitation_group(
        &self,
        group_ix: usize,
        group: &ElicitationFieldGroup,
        group_labels: &CachedGroupLabels,
        elicit: &PendingElicitation,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let field = &group.field;
        let t = &self.theme;
        let hover_bg = t.hover;
        let accent = t.accent;
        let accent_tint = t.accent_tint_bg;
        let control = t.control;

        let label_row = div()
            .w_full()
            .min_w_0()
            .flex()
            .items_start()
            .gap(px(5.))
            .child(
                div()
                    .debug_selector(move || format!("elicit-group-title-{group_ix}"))
                    .min_w_0()
                    .flex_shrink(1.)
                    .text_size(aera_ui::rem_px(13.5))
                    .line_height(aera_ui::rem_px(19.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.fg)
                    .child(group_labels.title.clone()),
            )
            .when(field.required, |d| {
                d.child(
                    div()
                        .flex_shrink_0()
                        .text_size(aera_ui::rem_px(13.))
                        .line_height(aera_ui::rem_px(19.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.danger)
                        .child("*"),
                )
            });

        let other_row = group
            .other_field
            .as_ref()
            .map(|other| self.render_other_option_row(group_ix, field, other, elicit, cx));

        let control_el: AnyElement = match &field.kind {
            ElicitationFieldKind::SingleSelect { choices, .. } => {
                let other_active = elicit.draft.other_active.contains(&field.key);
                let selected = if other_active {
                    None
                } else {
                    elicit
                        .draft
                        .single_values
                        .get(&field.key)
                        .map(String::as_str)
                };
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .children(
                        choices
                            .iter()
                            .zip(group_labels.choices.iter())
                            .enumerate()
                            .map(|(opt_ix, (choice, labels))| {
                                let is_selected = selected == Some(choice.value.as_str());
                                self.render_choice_option_row(
                                    "elicit-single-opt",
                                    group_ix * 1000 + opt_ix,
                                    &field.key,
                                    &choice.value,
                                    labels,
                                    false,
                                    is_selected,
                                    cx,
                                )
                            }),
                    )
                    .when_some(other_row, gpui::ParentElement::child)
                    .into_any_element()
            }
            ElicitationFieldKind::MultiSelect { choices, .. } => {
                let selected_set = elicit.draft.multi_values.get(&field.key);
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .children(
                        choices
                            .iter()
                            .zip(group_labels.choices.iter())
                            .enumerate()
                            .map(|(opt_ix, (choice, labels))| {
                                let is_selected =
                                    selected_set.is_some_and(|set| set.contains(&choice.value));
                                self.render_choice_option_row(
                                    "elicit-multi-opt",
                                    group_ix * 1000 + opt_ix,
                                    &field.key,
                                    &choice.value,
                                    labels,
                                    true,
                                    is_selected,
                                    cx,
                                )
                            }),
                    )
                    .when_some(other_row, gpui::ParentElement::child)
                    .into_any_element()
            }
            ElicitationFieldKind::Boolean { default } => {
                let current = elicit
                    .draft
                    .bool_values
                    .get(&field.key)
                    .copied()
                    .unwrap_or(*default);
                let key_yes = field.key.clone();
                let key_no = field.key.clone();
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        div()
                            .id(("elicit-bool-yes", group_ix))
                            .px(px(14.))
                            .py(px(6.))
                            .rounded(px(7.))
                            .bg(if current { accent_tint } else { control })
                            .border_1()
                            .border_color(if current {
                                accent.opacity(0.65)
                            } else {
                                gpui::transparent_black()
                            })
                            .text_size(aera_ui::rem_px(12.5))
                            .font_weight(if current {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::MEDIUM
                            })
                            .text_color(if current { accent } else { t.muted })
                            .cursor_pointer()
                            .hover(move |s| s.bg(if current { accent_tint } else { hover_bg }))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.set_elicitation_bool(key_yes.clone(), true, cx);
                                }),
                            )
                            .child("Yes"),
                    )
                    .child(
                        div()
                            .id(("elicit-bool-no", group_ix))
                            .px(px(14.))
                            .py(px(6.))
                            .rounded(px(7.))
                            .bg(if current { control } else { accent_tint })
                            .border_1()
                            .border_color(if current {
                                gpui::transparent_black()
                            } else {
                                accent.opacity(0.65)
                            })
                            .text_size(aera_ui::rem_px(12.5))
                            .font_weight(if current {
                                FontWeight::MEDIUM
                            } else {
                                FontWeight::SEMIBOLD
                            })
                            .text_color(if current { t.muted } else { accent })
                            .cursor_pointer()
                            .hover(move |s| s.bg(if current { hover_bg } else { accent_tint }))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.set_elicitation_bool(key_no.clone(), false, cx);
                                }),
                            )
                            .child("No"),
                    )
                    .into_any_element()
            }
            ElicitationFieldKind::Text { .. }
            | ElicitationFieldKind::Integer { .. }
            | ElicitationFieldKind::Number { .. } => {
                if let Some(input) = elicit.text_inputs.get(&field.key).cloned() {
                    let input_for_focus = input.clone();
                    div()
                        .id(("elicit-text-box", group_ix))
                        .w_full()
                        .min_w_0()
                        .px(px(9.))
                        .py(px(6.))
                        .rounded(px(7.))
                        .bg(t.bg)
                        .border_1()
                        .border_color(t.border)
                        .cursor(CursorStyle::IBeam)
                        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                            cx.stop_propagation();
                            let focus = input_for_focus.read(cx).focus_handle(cx);
                            window.focus(&focus, cx);
                        })
                        .child(input)
                        .into_any_element()
                } else {
                    div().into_any_element()
                }
            }
        };

        div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(label_row)
            .when_some(group_labels.description.as_ref(), |d, desc| {
                d.child(
                    div()
                        .w_full()
                        .min_w_0()
                        .debug_selector(move || format!("elicit-group-desc-{group_ix}"))
                        .text_size(aera_ui::rem_px(11.5))
                        .line_height(aera_ui::rem_px(16.))
                        .text_color(t.muted)
                        .child(desc.clone()),
                )
            })
            .child(control_el)
            .into_any_element()
    }
}
