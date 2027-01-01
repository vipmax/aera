use super::*;

impl ChatView {
    pub(crate) fn remeasure_composer_row(&self) {
        let idx = self.model.items.len();
        if idx < self.list_state.item_count() {
            self.apply_ops(vec![ListOp::Remeasure(idx..idx + 1)]);
        }
    }

    pub(crate) fn remeasure_permission_rows(&self) {
        let idx = self.model.items.len();
        if idx < self.list_state.item_count() {
            let start = idx.saturating_sub(1);
            self.apply_ops(vec![ListOp::Remeasure(start..idx + 1)]);
        }
    }

    pub(super) fn start_aura_fade_if_needed(
        &mut self,
        prev_active_turn: Option<i32>,
        cx: &mut Context<Self>,
    ) {
        let Some(turn_id) = prev_active_turn else {
            return;
        };
        if self.model.active_streaming_turn_id().is_some() {
            return;
        }
        self.overlays.fading_aura_turn = Some(turn_id);
        self.overlays.fading_aura_seq = self.overlays.fading_aura_seq.wrapping_add(1);
        let seq = self.overlays.fading_aura_seq;
        cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(460))
                .await;
            let _ = weak.update(cx, |this, cx| {
                if this.overlays.fading_aura_seq == seq {
                    this.overlays.fading_aura_turn = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn prune_inline_images_after_list_prepaint(&mut self, cx: &mut Context<Self>) {
        let entry_count = self.render_cache.inline_images.borrow().entry_count();
        if entry_count <= crate::inline_image::MAX_CACHED_INLINE_IMAGES {
            return;
        }
        let (first_ix, last_ix) = {
            let bounds = self.selection_state.rendered_row_bounds.borrow();
            (
                bounds.first().map_or(usize::MAX, |&(ix, _)| ix),
                bounds.last().map_or(usize::MAX, |&(ix, _)| ix),
            )
        };
        let state = (
            entry_count,
            first_ix,
            last_ix,
            self.queue.queued_prompts.len(),
        );
        if self.render_cache.last_pruned_image_state.get() == state {
            return;
        }
        let mut protected = std::collections::HashSet::new();
        for &(ix, _) in self.selection_state.rendered_row_bounds.borrow().iter() {
            if let Some(img_id) = self
                .model
                .items
                .get(ix)
                .and_then(|item| item.as_image())
                .and_then(|img| img.image.as_ref())
                .map(|img| img.id())
            {
                protected.insert(img_id);
            }
        }
        for queued in &self.queue.queued_prompts {
            for img in queued.input.read(cx).image_iter() {
                protected.insert(img.gpui_image.id());
            }
        }
        let evicted = self
            .render_cache
            .inline_images
            .borrow_mut()
            .prune_offscreen(&protected, cx);
        let new_count = self.render_cache.inline_images.borrow().entry_count();
        self.render_cache.last_pruned_image_state.set((
            new_count,
            first_ix,
            last_ix,
            self.queue.queued_prompts.len(),
        ));
        if !evicted.is_empty() {
            let evicted_set = (evicted.len() > 8).then(|| {
                evicted
                    .iter()
                    .copied()
                    .collect::<std::collections::HashSet<u64>>()
            });
            for item in &self.model.items {
                if item
                    .as_image()
                    .and_then(|img| img.image.as_ref())
                    .is_some_and(|img| {
                        let id = img.id();
                        evicted_set
                            .as_ref()
                            .map_or_else(|| evicted.contains(&id), |set| set.contains(&id))
                    })
                {
                    self.render_cache.row_cache.remove(item.id);
                }
            }
        }
    }

    fn prune_tool_multibuffers_after_list_prepaint(&mut self, cx: &App) {
        let cache_len = self.render_cache.tool_multibuffers.borrow().len();
        if cache_len == 0 {
            self.render_cache.pending_tool_mb_prune.set(false);
            return;
        }
        let (first_ix, last_ix) = {
            let bounds = self.selection_state.rendered_row_bounds.borrow();
            (
                bounds.first().map_or(usize::MAX, |&(ix, _)| ix),
                bounds.last().map_or(usize::MAX, |&(ix, _)| ix),
            )
        };
        let vis_state = (
            cache_len,
            first_ix,
            last_ix,
            self.queue.inline_quote_drafts.len(),
        );
        let needs_collapse_sweep = self.render_cache.pending_tool_mb_prune.replace(false);
        let vis_changed = self.render_cache.last_pruned_tool_mb_vis.get() != vis_state;
        if !needs_collapse_sweep && !vis_changed {
            return;
        }

        // Refresh LRU recency for currently visible cached multibuffers (including row-cached
        // rows that skipped `render_tool_multibuffer` on scroll).
        if vis_changed {
            let cache = self.render_cache.tool_multibuffers.borrow();
            let mut last_used = self.render_cache.tool_multibuffer_last_used.borrow_mut();
            let mut clock = self.render_cache.tool_multibuffer_clock.get();
            for &(ix, _) in self.selection_state.rendered_row_bounds.borrow().iter() {
                if let Some(item) = self.model.items.get(ix)
                    && cache.contains_key(&item.id)
                {
                    clock = clock.wrapping_add(1);
                    last_used.insert(item.id, clock);
                }
            }
            self.render_cache.tool_multibuffer_clock.set(clock);
        }

        if !needs_collapse_sweep && cache_len <= super::MAX_TOOL_MULTIBUFFERS {
            self.render_cache.last_pruned_tool_mb_vis.set(vis_state);
            return;
        }

        let mut protected: std::collections::HashSet<u64> =
            if let Some(ref role) = self.subagent_role {
                role.root_chat.upgrade().map_or_default(|root| {
                    root.read(cx)
                        .queue
                        .inline_quote_drafts
                        .iter()
                        .filter_map(|draft| {
                            let mb = draft.multibuffer.as_ref()?;
                            let sub = draft.subagent.as_ref()?;
                            (!mb.detached
                                && !sub.detached
                                && sub.subagent_session_id == role.session_id)
                                .then_some(mb.item_id)
                                .flatten()
                        })
                        .collect()
                })
            } else {
                self.queue
                    .inline_quote_drafts
                    .iter()
                    .filter_map(|draft| {
                        let mb = draft.multibuffer.as_ref()?;
                        (draft.subagent.is_none() && !mb.detached)
                            .then_some(mb.item_id)
                            .flatten()
                    })
                    .collect()
            };

        let mut to_evict = Vec::new();
        {
            let cache = self.render_cache.tool_multibuffers.borrow();
            if needs_collapse_sweep {
                // Single O(N) pass over `self.model.items` instead of O(M * N).
                let mut still_expanded = std::collections::HashSet::with_capacity(cache.len());
                for item in &self.model.items {
                    if item.expanded && cache.contains_key(&item.id) {
                        still_expanded.insert(item.id);
                    }
                }
                for &item_id in cache.keys() {
                    if !protected.contains(&item_id) && !still_expanded.contains(&item_id) {
                        to_evict.push(item_id);
                    }
                }
            }

            let remaining = cache.len().saturating_sub(to_evict.len());
            if remaining > super::MAX_TOOL_MULTIBUFFERS {
                for &(ix, _) in self.selection_state.rendered_row_bounds.borrow().iter() {
                    if let Some(item) = self.model.items.get(ix) {
                        protected.insert(item.id);
                    }
                }
                let drop_needed = remaining - super::MAX_TOOL_MULTIBUFFERS;
                let last_used = self.render_cache.tool_multibuffer_last_used.borrow();
                let mut candidates: Vec<(u64, u64)> = cache
                    .keys()
                    .copied()
                    .filter(|id| !protected.contains(id) && !to_evict.contains(id))
                    .map(|id| (last_used.get(&id).copied().unwrap_or(0), id))
                    .collect();
                if drop_needed < candidates.len() {
                    candidates.select_nth_unstable_by_key(drop_needed - 1, |&(age, _)| age);
                }
                for &(_, id) in &candidates[..drop_needed.min(candidates.len())] {
                    to_evict.push(id);
                }
            }
        }

        if !to_evict.is_empty() {
            let mut cache = self.render_cache.tool_multibuffers.borrow_mut();
            let mut subs = self.render_cache.tool_multibuffer_subs.borrow_mut();
            let mut last_used = self.render_cache.tool_multibuffer_last_used.borrow_mut();
            for item_id in to_evict {
                cache.remove(&item_id);
                subs.remove(&item_id);
                last_used.remove(&item_id);
                self.render_cache.row_cache.remove(item_id);
            }
        }
        let new_len = self.render_cache.tool_multibuffers.borrow().len();
        self.render_cache.last_pruned_tool_mb_vis.set((
            new_len,
            first_ix,
            last_ix,
            self.queue.inline_quote_drafts.len(),
        ));
    }

    fn prune_inline_videos_after_list_prepaint(&mut self, cx: &mut Context<Self>) {
        let mut visible_item_ids: HashSet<u64> = HashSet::new();
        let composer_row_ix = self.model.items.len();
        let mut composer_visible = false;
        for &(ix, _) in self.selection_state.rendered_row_bounds.borrow().iter() {
            if ix == composer_row_ix {
                composer_visible = true;
            } else if let Some(item) = self.model.items.get(ix) {
                visible_item_ids.insert(item.id);
            }
        }

        if !composer_visible {
            self.input_state.update(cx, |input, cx| {
                input.pause_and_release_inline_videos(cx);
            });
        }

        if self.render_cache.inline_videos.borrow().is_empty() {
            return;
        }
        let active_queue_ids: HashSet<u64> =
            self.queue.queued_prompts.iter().map(|q| q.id).collect();

        let mut to_release: Vec<Entity<crate::inline_video::InlineVideoView>> = Vec::new();
        let mut to_remove: Vec<crate::inline_video::InlineVideoSlotKey> = Vec::new();
        {
            let videos = self.render_cache.inline_videos.borrow();
            for (&key, (_, entity, _)) in videos.iter() {
                match key {
                    crate::inline_video::InlineVideoSlotKey::Sent { item_id, .. } => {
                        if !visible_item_ids.contains(&item_id) {
                            if entity.read(cx).has_player() {
                                to_release.push(entity.clone());
                            }
                            if videos.len() > 24 {
                                to_remove.push(key);
                            }
                        }
                    }
                    crate::inline_video::InlineVideoSlotKey::Queued { queue_id, .. } => {
                        if !active_queue_ids.contains(&queue_id) {
                            to_remove.push(key);
                        } else if !composer_visible && entity.read(cx).has_player() {
                            to_release.push(entity.clone());
                        }
                    }
                }
            }
        }
        for entity in to_release {
            entity.update(
                cx,
                crate::inline_video::InlineVideoView::pause_and_release_player,
            );
        }
        if !to_remove.is_empty() {
            let mut videos = self.render_cache.inline_videos.borrow_mut();
            let mut failed = self.render_cache.failed_inline_videos.borrow_mut();
            for key in to_remove {
                videos.remove(&key);
                failed.retain(|(k, _)| *k != key);
                if let crate::inline_video::InlineVideoSlotKey::Sent { item_id, .. } = key {
                    self.render_cache.row_cache.remove(item_id);
                }
            }
        }
    }

    pub fn sync_after_list_prepaint(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.prune_mermaid_cache_after_list_prepaint(cx);
        self.prune_inline_images_after_list_prepaint(cx);
        self.prune_inline_videos_after_list_prepaint(cx);
        self.prune_tool_multibuffers_after_list_prepaint(cx);
        if self.scroll.is_top_aligned && self.list_state.max_offset_for_scrollbar().y > px(0.) {
            let prev_top = self.list_state.logical_scroll_top();
            let inline_quote_active = self.scroll.pending_reveal_inline_quote.is_some()
                || (self.has_any_inline_quote_for_view(cx) && !self.scroll.pending_reveal_composer);
            let suppress_follow_tail =
                std::mem::take(&mut self.scroll.suppress_follow_tail_on_overflow);
            let follow_tail = !inline_quote_active
                && !suppress_follow_tail
                && (self.model.is_streaming || self.scroll.follow_tail_on_overflow);
            self.scroll.follow_tail_on_overflow = false;
            self.list_state.set_alignment(ListAlignment::Bottom);
            self.scroll.is_top_aligned = false;
            if follow_tail {
                self.scroll_to_end();
                self.scroll.pending_reveal_inline_quote = None;
                self.scroll.pending_reveal_composer = false;
            } else {
                self.list_state.scroll_to(prev_top);
            }
            let weak = cx.weak_entity();
            cx.defer(move |cx| {
                let _ = weak.update(cx, |_, cx| cx.notify());
            });
            return;
        }
        if !self.scroll.is_top_aligned
            && self.list_state.viewport_bounds().size.height > px(1.)
            && self.list_state.max_offset_for_scrollbar().y <= px(0.)
        {
            self.list_state.set_alignment(ListAlignment::Top);
            self.scroll.is_top_aligned = true;
            self.scroll.follow_tail_on_overflow = false;
            let weak = cx.weak_entity();
            cx.defer(move |cx| {
                let _ = weak.update(cx, |_, cx| cx.notify());
            });
            return;
        }
        self.scroll.follow_tail_on_overflow = false;
        self.scroll.suppress_follow_tail_on_overflow = false;
        let had_reveal_inline = self.scroll.pending_reveal_inline_quote.is_some();
        let mut adjusted_reveal = false;
        if let Some((reveal_item_id, draft_id)) = self.scroll.pending_reveal_inline_quote.take()
            && let Some(ix) = self.model.items.iter().position(|b| b.id == reveal_item_id)
        {
            let vp = self.list_state.viewport_bounds();
            if vp.size.height > px(1.) {
                if let Some(card) = self.inline_quote_bounds(draft_id) {
                    if card.top() < vp.top() {
                        self.list_state.scroll_by(card.top() - vp.top() - px(8.));
                        adjusted_reveal = true;
                    } else if card.bottom() > vp.bottom() {
                        let max_delta = (card.top() - vp.top()).max(px(0.));
                        let needed = (card.bottom() - vp.bottom() + px(8.)).min(max_delta);
                        if needed > px(0.5) {
                            self.list_state.scroll_by(needed);
                            adjusted_reveal = true;
                        }
                    }
                } else if let Some(row) = self.row_bounds(ix) {
                    if row.top() < vp.top() {
                        self.list_state.scroll_to(ListOffset {
                            item_ix: ix,
                            offset_in_item: px(0.),
                        });
                        adjusted_reveal = true;
                    } else if row.bottom() > vp.bottom() {
                        let max_delta = (row.top() - vp.top()).max(px(0.));
                        let needed = (row.bottom() - vp.bottom() + px(8.)).min(max_delta);
                        if needed > px(0.5) {
                            self.list_state.scroll_by(needed);
                            adjusted_reveal = true;
                        }
                    }
                } else {
                    self.list_state.scroll_to_reveal_item(ix);
                    adjusted_reveal = true;
                }
            }
        }
        if self.scroll.pending_reveal_composer {
            self.scroll.pending_reveal_composer = false;
            let vp = self.list_state.viewport_bounds();
            if vp.size.height > px(1.) {
                let composer_ix = self.model.items.len();
                if let Some(row) = self.row_bounds(composer_ix) {
                    if row.bottom() > vp.bottom() {
                        let max_delta = (row.top() - vp.top()).max(px(0.));
                        let needed = (row.bottom() - vp.bottom()).min(max_delta);
                        if needed > px(0.5) {
                            self.list_state.scroll_by(needed);
                            adjusted_reveal = true;
                        }
                    } else if row.top() < vp.top() {
                        self.scroll_to_end();
                        adjusted_reveal = true;
                    }
                } else {
                    self.scroll_to_end();
                    adjusted_reveal = true;
                }
            }
        }
        {
            let mut blocks = self.selection_state.rendered_texts.borrow_mut();
            if !blocks.is_sorted_by_key(|b| (b.idx, b.base_offset)) {
                blocks.sort_by_key(|b| (b.idx, b.base_offset));
            }
        }
        if let Some(m) = self.search.pending_reveal_match.take() {
            let retries = self.search.pending_reveal_retries;
            self.search.pending_reveal_retries = 0;
            let vp = self.list_state.viewport_bounds();
            if vp.size.height <= px(1.) {
                if retries > 0 {
                    self.search.pending_reveal_match = Some(m);
                    self.search.pending_reveal_retries = retries - 1;
                    adjusted_reveal = true;
                }
            } else if let Some((m_top, m_bottom)) = self.search_match_y_range(m) {
                let top_pad = if vp.size.height > px(140.) {
                    px(52.)
                } else {
                    px(8.)
                };
                let bot_pad = if vp.size.height > px(140.) {
                    px(24.)
                } else {
                    px(8.)
                };
                let prev_top = self.list_state.logical_scroll_top();
                let mut scrolled = false;
                if m_top < vp.top() + top_pad - px(0.5) {
                    self.list_state.scroll_by(m_top - (vp.top() + top_pad));
                    scrolled = self.list_state.logical_scroll_top() != prev_top;
                } else if m_bottom > vp.bottom() - bot_pad + px(0.5) {
                    let max_delta = (m_top - (vp.top() + top_pad)).max(px(0.));
                    let needed = (m_bottom - (vp.bottom() - bot_pad)).min(max_delta);
                    if needed > px(0.5) {
                        self.list_state.scroll_by(needed);
                        scrolled = self.list_state.logical_scroll_top() != prev_top;
                    }
                }
                if scrolled {
                    adjusted_reveal = true;
                    if retries > 0 {
                        self.search.pending_reveal_match = Some(m);
                        self.search.pending_reveal_retries = retries - 1;
                    }
                }
            } else if retries > 0 {
                self.list_state.scroll_to_reveal_item(m.item_idx);
                self.search.pending_reveal_match = Some(m);
                self.search.pending_reveal_retries = retries - 1;
                adjusted_reveal = true;
            }
        }
        if let Some((anchor, retries)) = self.scroll.pending_reveal_caret.take() {
            let vp = self.list_state.viewport_bounds();
            if vp.size.height <= px(1.) {
                if retries > 0 {
                    self.scroll.pending_reveal_caret = Some((anchor, retries - 1));
                    adjusted_reveal = true;
                }
            } else if let Some(rect) = self.caret_screen_rect_for(anchor) {
                let pad = if vp.size.height > px(96.) {
                    px(16.)
                } else {
                    px(4.)
                };
                let prev_top = self.list_state.logical_scroll_top();
                let mut scrolled = false;
                if rect.top() < vp.top() + pad - px(0.5) {
                    self.list_state.scroll_by(rect.top() - (vp.top() + pad));
                    scrolled = self.list_state.logical_scroll_top() != prev_top;
                } else if rect.bottom() > vp.bottom() - pad + px(0.5) {
                    let max_delta = (rect.top() - (vp.top() + pad)).max(px(0.));
                    let needed = (rect.bottom() - (vp.bottom() - pad)).min(max_delta);
                    if needed > px(0.5) {
                        self.list_state.scroll_by(needed);
                        scrolled = self.list_state.logical_scroll_top() != prev_top;
                    }
                }
                if scrolled {
                    adjusted_reveal = true;
                    if retries > 0 {
                        self.scroll.pending_reveal_caret = Some((anchor, retries - 1));
                    }
                }
            } else if retries > 0
                && let Some(ix) = self.model.items.iter().position(|b| b.id == anchor.item_id)
            {
                self.list_state.scroll_to_reveal_item(ix);
                self.scroll.pending_reveal_caret = Some((anchor, retries - 1));
                adjusted_reveal = true;
            }
        }
        if adjusted_reveal {
            let weak = cx.weak_entity();
            cx.defer(move |cx| {
                let _ = weak.update(cx, |_, cx| cx.notify());
            });
        }
        if self.scroll.restore_tail_on_inline_quote_dismiss
            && !self.queue.inline_quote_drafts.is_empty()
            && !self.scroll.is_top_aligned
            && !had_reveal_inline
            && self.row_bounds(self.model.items.len()).is_none()
            && !self.is_at_bottom()
        {
            self.scroll.restore_tail_on_inline_quote_dismiss = false;
        }
        let vp = self.list_state.viewport_bounds();
        self.sync_caret_blink_after_prepaint(window, cx);
        if vp.size.height > px(1.) {
            let composer_ix = self.model.items.len();
            let composer_visible = self
                .row_bounds(composer_ix)
                .is_some_and(|r| r.bottom() > vp.top() && r.top() < vp.bottom());
            if !composer_visible {
                if self.input_state.read(cx).has_blink_task() {
                    self.input_state
                        .update(cx, |inp, _| inp.pause_blink_if_active());
                }
                for queued in &self.queue.queued_prompts {
                    if queued.input.read(cx).has_blink_task() {
                        queued
                            .input
                            .update(cx, |inp, _| inp.pause_blink_if_active());
                    }
                }
                for draft in &self.queue.inline_quote_drafts {
                    if draft.composer_input.read(cx).has_blink_task() {
                        draft
                            .composer_input
                            .update(cx, |inp, _| inp.pause_blink_if_active());
                    }
                }
            }
            if let Some(ref role) = self.subagent_role {
                let subagent_inputs: Vec<(u64, Entity<PromptInput>)> =
                    role.root_chat.upgrade().map_or_default(|root| {
                        root.read(cx)
                            .queue
                            .inline_quote_drafts
                            .iter()
                            .filter_map(|d| {
                                let sub = d.subagent.as_ref()?;
                                (d.multibuffer.is_none()
                                    && !sub.detached
                                    && sub.subagent_session_id == role.session_id)
                                    .then(|| (d.id, d.input.clone()))
                            })
                            .collect()
                    });
                for (draft_id, input) in subagent_inputs {
                    let draft_visible = self
                        .inline_quote_bounds(draft_id)
                        .is_some_and(|r| r.bottom() > vp.top() && r.top() < vp.bottom());
                    if !draft_visible && input.read(cx).has_blink_task() {
                        input.update(cx, |inp, _| inp.pause_blink_if_active());
                    }
                }
            } else {
                for draft in &self.queue.inline_quote_drafts {
                    if draft.multibuffer.is_some()
                        || draft.terminal.is_some()
                        || draft.markdown.is_some()
                        || draft.subagent.is_some()
                    {
                        continue;
                    }
                    let draft_visible = self
                        .inline_quote_bounds(draft.id)
                        .is_some_and(|r| r.bottom() > vp.top() && r.top() < vp.bottom());
                    if !draft_visible && draft.input.read(cx).has_blink_task() {
                        draft.input.update(cx, |inp, _| inp.pause_blink_if_active());
                    }
                }
            }
        }

        let sticky = self.compute_sticky_avatar();
        let scrolled_up = !self.is_at_bottom();

        if sticky != self.scroll.last_render_sticky
            || scrolled_up != self.scroll.last_render_scrolled_up
        {
            let weak = cx.weak_entity();
            cx.defer(move |cx| {
                let _ = weak.update(cx, |_, cx| cx.notify());
            });
        }
    }

    pub fn apply_ops_raw(&self, ops: Vec<ListOp>) {
        let track_search = self.search.open;
        for op in ops {
            match op {
                ListOp::Splice { range, count } => {
                    if track_search {
                        // Also rescan the item immediately before a tail splice because its
                        // `allow_incomplete_links` status may change when a new tail block arrives.
                        self.search.mark_dirty_from(range.start.saturating_sub(1));
                    }
                    let old_len = range.end.saturating_sub(range.start);
                    self.selection_state
                        .rendered_row_bounds
                        .borrow_mut()
                        .retain_mut(|(ix, _)| {
                            if *ix < range.start {
                                true
                            } else if *ix < range.end {
                                false
                            } else {
                                *ix = ix.saturating_sub(old_len).saturating_add(count);
                                true
                            }
                        });
                    if old_len > 0 {
                        self.render_cache.row_cache.prune_missing(&self.model.items);
                        if !self.render_cache.tool_multibuffers.borrow().is_empty() {
                            self.render_cache.pending_tool_mb_prune.set(true);
                        }
                    }
                    self.list_state.splice(range, count);
                }
                ListOp::Remeasure(range) => {
                    if track_search {
                        self.search.mark_dirty_from(range.start);
                    }
                    if !self.render_cache.tool_multibuffers.borrow().is_empty() {
                        self.render_cache.pending_tool_mb_prune.set(true);
                    }
                    self.list_state.remeasure_items(range);
                }
                ListOp::Reset(count) => {
                    if track_search {
                        self.search.mark_dirty_from(0);
                    }
                    self.selection_state
                        .rendered_row_bounds
                        .borrow_mut()
                        .clear();
                    self.render_cache.text.borrow_mut().clear();
                    self.render_cache.code.borrow_mut().clear();
                    self.render_cache.table.borrow_mut().clear();
                    self.render_cache.table_scrolls.borrow_mut().clear();
                    self.render_cache.mermaid_states.borrow_mut().clear();
                    self.render_cache.pending_mermaid_retain.set(true);
                    self.render_cache.pending_tool_mb_prune.set(true);
                    self.render_cache.last_pruned_tool_mb_vis.set((0, 0, 0, 0));
                    self.render_cache.last_pruned_image_state.set((0, 0, 0, 0));
                    self.render_cache.tool_headers.borrow_mut().clear();
                    self.render_cache.edited_files.borrow_mut().clear();
                    self.render_cache.row_cache.clear();
                    self.list_state.reset(count + 1);
                }
            }
        }
    }

    pub fn apply_ops(&self, ops: Vec<ListOp>) {
        self.apply_ops_raw(ops);
    }

    pub fn current_scroll_y(&self) -> Pixels {
        let count = self.model.items.len() + 1;
        let raw_max = self.list_state.max_offset_for_scrollbar().y;
        let max_y = if f32::from(raw_max).is_finite() {
            raw_max.max(px(0.))
        } else {
            px(0.)
        };
        if self.list_state.logical_scroll_top().item_ix >= count {
            max_y
        } else {
            let raw_cur = -self.list_state.scroll_px_offset_for_scrollbar().y;
            if f32::from(raw_cur).is_finite() {
                raw_cur.clamp(px(0.), max_y)
            } else {
                px(0.)
            }
        }
    }

    pub fn scroll_to_end(&mut self) {
        self.scroll.follow_tail_on_overflow = true;
        self.scroll.suppress_follow_tail_on_overflow = false;
        self.scroll.restore_tail_on_inline_quote_dismiss = false;
        let total = self.model.items.len() + 1;
        if self.list_state.viewport_bounds().size.height > px(1.) {
            // Switch alignment synchronously so a message crossing the overflow threshold
            // renders bottom-aligned on frame 0 instead of snapping up on the next frame.
            self.list_state.set_alignment(ListAlignment::Bottom);
            self.scroll.is_top_aligned = false;
            // For `ListAlignment::Bottom`, setting scrollbar offset to bottom clears
            // `logical_scroll_top` (`None`), enabling native single-frame tail following.
            self.list_state
                .set_offset_from_scrollbar(Point::new(px(0.), px(-1_000_000.)));
        } else {
            self.list_state.scroll_to(ListOffset {
                item_ix: total,
                offset_in_item: px(0.),
            });
        }
    }

    pub fn show_toast(&mut self, msg: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.overlays.toast_seq += 1;
        let seq = self.overlays.toast_seq;
        self.overlays.toast = Some(msg.into());
        cx.notify();

        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1600))
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.overlays.toast_seq == seq {
                    view.overlays.toast = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub fn toggle_expanded(&mut self, idx: usize, cx: &mut Context<Self>) {
        let old_list_count = self.model.items.len() + 1;
        let top = self.list_state.logical_scroll_top();
        let vp = self.list_state.viewport_bounds();
        let (was_expanded, target_id, group_id, is_tool_group, is_tool_call, expand_blob_hash) =
            if let Some(item) = self.model.items.get(idx) {
                let was_exp = item.expanded;
                let kind = item.kind();
                let hash = (!was_exp)
                    .then(|| {
                        item.as_tool_call().and_then(|t| {
                            t.is_body_offloaded().then(|| t.body_blob.clone()).flatten()
                        })
                    })
                    .flatten();
                (
                    was_exp,
                    item.id,
                    item.group_id,
                    kind == crate::model::BlockKind::ToolGroup,
                    kind == crate::model::BlockKind::ToolCall,
                    hash,
                )
            } else {
                (false, 0, 0, false, false, None)
            };
        let idx_in_view = self
            .selection_state
            .rendered_row_bounds
            .borrow()
            .iter()
            .any(|&(row_ix, _)| row_ix == idx);

        if self.scroll.is_top_aligned && !was_expanded {
            self.scroll.follow_tail_on_overflow = false;
            self.scroll.suppress_follow_tail_on_overflow = true;
        }

        let anchor = if top.item_ix >= old_list_count {
            self.selection_state
                .rendered_row_bounds
                .borrow()
                .iter()
                .filter(|(_, b)| b.bottom() > vp.top() + px(0.5))
                .min_by_key(|(ix, _)| *ix)
                .map(|&(first_ix, b)| ListOffset {
                    item_ix: first_ix,
                    offset_in_item: (vp.origin.y - b.origin.y).max(px(0.)),
                })
        } else {
            None
        };

        let ops = self.model.toggle_expanded(idx);
        self.apply_ops(ops);
        if was_expanded {
            if is_tool_call {
                self.tool_blobs.in_flight.remove(&target_id);
                self.tool_blobs.pending_review.remove(&target_id);
                self.evict_tool_multibuffers(&[target_id]);
                self.model.evict_tool_call_body_if_persisted(target_id);
            } else if is_tool_group {
                let child_ids = self.model.evict_tool_group_children_bodies(group_id);
                if self.selection_state.selection.is_some_and(|sel| {
                    child_ids.contains(&sel.focus.item_id)
                        || child_ids.contains(&sel.anchor.item_id)
                }) {
                    self.selection_state.selection = Some(ChatSelection::caret(TextAnchor {
                        item_id: target_id,
                        offset: 0,
                    }));
                    self.selection_state.resolved_index_hint.set(None);
                }
                for child_id in &child_ids {
                    self.tool_blobs.in_flight.remove(child_id);
                    self.tool_blobs.pending_review.remove(child_id);
                }
                self.evict_tool_multibuffers(&child_ids);
            }
        } else if let Some(hash) = expand_blob_hash {
            self.ensure_tool_blob_loaded(target_id, hash, false, cx);
        } else if is_tool_group {
            self.rehydrate_expanded_offloaded_tools(cx);
        }
        let new_list_count = self.model.items.len() + 1;

        if let Some(mut offset) = anchor {
            if !idx_in_view && idx < offset.item_ix {
                if !was_expanded
                    || self.scroll.is_top_aligned
                    || !self
                        .list_state
                        .reconcile_after_collapse(is_tool_group.then_some(idx))
                {
                    self.scroll_to_end();
                } else {
                    self.scroll.is_top_aligned = true;
                    self.scroll.follow_tail_on_overflow = false;
                }
                cx.notify();
                return;
            }
            if new_list_count < old_list_count {
                let removed = old_list_count - new_list_count;
                if offset.item_ix > idx + removed {
                    offset.item_ix -= removed;
                } else if offset.item_ix > idx {
                    offset.item_ix = idx;
                    offset.offset_in_item = px(0.);
                }
            }
            if offset.item_ix >= new_list_count {
                offset.item_ix = new_list_count.saturating_sub(1);
                offset.offset_in_item = px(0.);
            }
            self.list_state.scroll_to(offset);
        }

        if was_expanded
            && !self.scroll.is_top_aligned
            && self
                .list_state
                .reconcile_after_collapse(is_tool_group.then_some(idx))
        {
            self.scroll.is_top_aligned = true;
            self.scroll.follow_tail_on_overflow = false;
        }
        cx.notify();
    }

    #[cfg(debug_assertions)]
    pub fn append_stress_history(&mut self, cx: &mut Context<Self>) {
        if self.model.is_streaming {
            return;
        }
        let ops = self.model.append_stress_history();
        self.apply_ops(ops);
        self.scroll_to_end();
        cx.notify();
    }

    #[cfg(debug_assertions)]
    pub fn append_stress_tools(&mut self, tool_count: usize, cx: &mut Context<Self>) {
        if self.model.is_streaming {
            return;
        }
        let ops = self.model.append_stress_tools(tool_count);
        self.apply_ops(ops);
        self.scroll_to_end();
        cx.notify();
    }

    #[cfg(debug_assertions)]
    pub fn reset_demo(&mut self, cx: &mut Context<Self>) {
        if self.model.is_streaming {
            return;
        }
        self.queue.queued_prompts.clear();
        self.queue.dispatch_on_connect = false;
        self.bump_queue_revision();
        self.overlays.zoom_pill.clear();
        self.clear_all_inline_quote_drafts(cx);
        self.tool_blobs.in_flight.clear();
        self.tool_blobs.pending_review.clear();
        self.render_cache.tool_multibuffers.borrow_mut().clear();
        self.render_cache.tool_multibuffer_subs.borrow_mut().clear();
        self.render_cache
            .tool_multibuffer_last_used
            .borrow_mut()
            .clear();
        self.render_cache.tool_multibuffer_clock.set(0);
        self.render_cache.pending_tool_mb_prune.set(false);
        self.render_cache.last_pruned_tool_mb_vis.set((0, 0, 0, 0));
        self.render_cache.last_pruned_image_state.set((0, 0, 0, 0));
        self.render_cache.table_scrolls.borrow_mut().clear();
        self.render_cache.mermaid.borrow_mut().clear(cx);
        self.render_cache.inline_images.borrow_mut().clear(Some(cx));
        self.render_cache.inline_videos.borrow_mut().clear();
        self.render_cache.failed_inline_videos.borrow_mut().clear();
        self.render_cache.mermaid_states.borrow_mut().clear();
        self.render_cache.pending_mermaid_retain.set(false);
        let op = self.model.reset_demo();
        self.apply_ops(vec![op]);
        self.remeasure_composer_row();
        self.sync_input_placeholder(cx);
        self.scroll_to_end();
        cx.notify();
    }

    pub(crate) fn pin_scroll_to_visual_top(&mut self, cx: &App) {
        if self.scroll.is_top_aligned {
            return;
        }
        let list_count = self.model.items.len() + 1;
        if self.list_state.logical_scroll_top().item_ix < list_count {
            return;
        }
        let vp = self.list_state.viewport_bounds();
        if vp.size.height <= px(1.) {
            return;
        }
        let anchor = self
            .selection_state
            .rendered_row_bounds
            .borrow()
            .iter()
            .filter(|(_, b)| b.bottom() > vp.top() + px(0.5))
            .min_by_key(|(ix, _)| *ix)
            .map(|&(first_ix, b)| ListOffset {
                item_ix: first_ix,
                offset_in_item: (vp.top() - b.top()).max(px(0.)),
            });
        if let Some(offset) = anchor {
            if self.has_any_inline_quote_for_view(cx) {
                self.scroll.restore_tail_on_inline_quote_dismiss = true;
            }
            self.list_state.scroll_to(offset);
        }
    }

    pub(crate) fn remeasure_item_by_id(&self, item_id: u64) {
        if let Some(idx) = self.model.items.iter().position(|b| b.id == item_id) {
            self.apply_ops(vec![ListOp::Remeasure(idx..idx + 1)]);
        }
    }

    pub(crate) fn compute_sticky_avatar(&self) -> StickyAvatarState {
        let item_count = self.model.items.len();
        let list_count = item_count + 1;
        let sticky_top = px(8.);
        let av = self.effective_avatar_size();
        let avatar_size = px(av);
        let push_gap = px(16.);
        let min_sticky_span = avatar_size + push_gap + px(24.);

        if item_count == 0 {
            return StickyAvatarState {
                active_turn_id: None,
                active_role: AuthorRole::Agent,
                is_sticking: false,
                sticky_y: sticky_top,
            };
        }

        let vp = self.list_state.viewport_bounds();
        let resolved_top = self.list_state.resolved_scroll_top();
        let row_bounds_for_frame = |ix: usize| -> Option<Bounds<Pixels>> {
            if let Some(top_off) = resolved_top {
                self.list_state
                    .unclipped_bounds_for_item_at(top_off, ix)
                    .or_else(|| {
                        (ix >= top_off.item_ix)
                            .then(|| self.row_bounds(ix))
                            .flatten()
                    })
            } else {
                self.row_bounds(ix)
            }
        };

        let (active_ix, active_prepaint_bounds) = if let Some(top_off) = resolved_top {
            if let Some(composer_b) = row_bounds_for_frame(item_count)
                && composer_b.origin.y - vp.origin.y <= sticky_top
            {
                return StickyAvatarState {
                    active_turn_id: None,
                    active_role: AuthorRole::User,
                    is_sticking: false,
                    sticky_y: sticky_top,
                };
            }
            // Advance active_ix to the item actually crossing `y = sticky_top`, so a turn
            // hands off cleanly to the next turn at `y == sticky_top` with zero jump.
            let mut ix = top_off.item_ix;
            while ix + 1 < list_count {
                if let Some(next_b) = row_bounds_for_frame(ix + 1)
                    && next_b.origin.y - vp.origin.y <= sticky_top
                {
                    ix += 1;
                    continue;
                }
                break;
            }
            (ix, None)
        } else {
            // In `ListAlignment::Bottom` pinned mode with unmeasured rows, read the
            // prepainted row bounds instead.
            let mut best_le: Option<(usize, Bounds<Pixels>)> = None;
            let mut min_row: Option<(usize, Bounds<Pixels>)> = None;
            for &(ix, b) in self.selection_state.rendered_row_bounds.borrow().iter() {
                if min_row.is_none_or(|(min_ix, _)| ix < min_ix) {
                    min_row = Some((ix, b));
                }
                if b.origin.y - vp.origin.y <= sticky_top
                    && best_le.is_none_or(|(best_ix, _)| ix > best_ix)
                {
                    best_le = Some((ix, b));
                }
            }
            let Some((ix, b)) = best_le.or(min_row) else {
                let cached = self.scroll.last_render_sticky.clone();
                if cached
                    .active_turn_id
                    .is_none_or(|tid| self.model.turn_first_index(tid).is_some())
                {
                    return cached;
                }
                return StickyAvatarState {
                    active_turn_id: None,
                    active_role: AuthorRole::User,
                    is_sticking: false,
                    sticky_y: sticky_top,
                };
            };
            (ix, Some(b))
        };

        if active_ix >= item_count {
            return StickyAvatarState {
                active_turn_id: None,
                active_role: AuthorRole::User,
                is_sticking: false,
                sticky_y: sticky_top,
            };
        }

        let active_item = &self.model.items[active_ix];
        let turn_id = active_item.turn_id;
        let role = active_item.author;

        // Include the bottom composer row (`item_count`) so the last turn's sticky avatar
        // gets pushed upward cleanly when the composer avatar approaches from below.
        let next_ix = self
            .model
            .next_turn_start_index(turn_id)
            .unwrap_or(item_count);
        let next_bounds = row_bounds_for_frame(next_ix);

        let Some(first_ix) = self.model.turn_first_index(turn_id) else {
            return StickyAvatarState {
                active_turn_id: Some(turn_id),
                active_role: role,
                is_sticking: false,
                sticky_y: sticky_top,
            };
        };

        let extra_top = if first_ix == 0 { px(14.) } else { px(0.) };
        let first_is_rendered = if let Some(top_off) = resolved_top {
            first_ix >= top_off.item_ix
        } else {
            self.selection_state
                .rendered_row_bounds
                .borrow()
                .iter()
                .any(|&(ix, _)| ix == first_ix)
        };
        let first_bounds = row_bounds_for_frame(first_ix).or_else(|| {
            if first_ix >= active_ix {
                return None;
            }
            let active_b = active_prepaint_bounds?;
            let h_above = self.list_state.measured_range_height(first_ix..active_ix)?;
            let first_h = self
                .list_state
                .measured_range_height(first_ix..first_ix + 1)?;
            let y = active_b.origin.y - h_above;
            Some(Bounds::from_corners(
                gpui::point(vp.origin.x, y),
                gpui::point(vp.origin.x + vp.size.width, y + first_h),
            ))
        });

        let long_enough = if let (Some(b), Some(next_b)) = (first_bounds, next_bounds) {
            (next_b.origin.y - b.origin.y) - extra_top >= min_sticky_span
        } else if let Some(total_h) = self.list_state.measured_range_height(first_ix..next_ix) {
            total_h - extra_top >= min_sticky_span
        } else if first_ix + 1 == next_ix
            && let Some(b) = first_bounds
        {
            b.size.height - extra_top >= min_sticky_span
        } else {
            true
        };

        if !long_enough {
            // Short turns do not pin at `sticky_top`. However, on a multi-item short turn
            // where `first_ix` is shorter than `avatar_size`, the inline avatar overhangs
            // below `first_ix` into the following row(s). Once `first_ix` scrolls completely
            // above the viewport and is unmounted by `ChatList`, keep painting the remaining
            // visible tail at its exact natural `inline_y` so it glides off-screen without
            // blinking, popping out, or jumping.
            if !first_is_rendered && let Some(b) = first_bounds {
                let inline_y = (b.origin.y - vp.origin.y) + extra_top;
                let has_aura = role == AuthorRole::Agent
                    && (self.model.active_streaming_turn_id() == Some(turn_id)
                        || self.overlays.fading_aura_turn == Some(turn_id));
                let visible_extent = if has_aura {
                    avatar_size + px(crate::aura::aura_padding(av))
                } else {
                    avatar_size
                };
                if inline_y + visible_extent > px(0.) {
                    return StickyAvatarState {
                        active_turn_id: Some(turn_id),
                        active_role: role,
                        is_sticking: true,
                        sticky_y: inline_y,
                    };
                }
            }
            return StickyAvatarState {
                active_turn_id: Some(turn_id),
                active_role: role,
                is_sticking: false,
                sticky_y: sticky_top,
            };
        }

        let should_stick = if let Some(b) = first_bounds {
            let inline_y = (b.origin.y - vp.origin.y) + extra_top;
            !first_is_rendered || inline_y < sticky_top
        } else {
            first_ix < active_ix
        };

        if !should_stick {
            return StickyAvatarState {
                active_turn_id: Some(turn_id),
                active_role: role,
                is_sticking: false,
                sticky_y: sticky_top,
            };
        }

        let mut sticky_y = sticky_top;
        if let Some(next_bounds) = next_bounds {
            let next_rel_y = next_bounds.origin.y - vp.origin.y;
            sticky_y = sticky_top.min(next_rel_y - avatar_size - push_gap);
        }

        StickyAvatarState {
            active_turn_id: Some(turn_id),
            active_role: role,
            is_sticking: true,
            sticky_y,
        }
    }

    #[cfg(debug_assertions)]
    pub(super) fn render_titlebar(
        &self,
        block_count: usize,
        is_streaming: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = &self.theme;
        let hover_bg = t.hover;
        div()
            .w_full()
            .h(px(40.))
            .pl(px(78.))
            .pr(px(14.))
            .bg(t.bg)
            .border_b_1()
            .border_color(t.border)
            .window_control_area(gpui::WindowControlArea::Drag)
            .on_mouse_down(MouseButton::Left, |ev, window, _| {
                if ev.click_count == 2 {
                    window.zoom_window();
                }
            })
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .h(px(28.))
                    .px(px(12.))
                    .rounded_full()
                    .bg(t.surface)
                    .border_1()
                    .border_color(t.border)
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(
                        div()
                            .text_size(aera_ui::rem_px(12.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.fg)
                            .child("📁 aera"),
                    )
                    .child(div().w(px(1.)).h(px(14.)).bg(t.border))
                    .child(
                        div()
                            .text_size(aera_ui::rem_px(12.5))
                            .text_color(t.muted)
                            .child("⑂ main"),
                    )
                    .child(div().w(px(1.)).h(px(14.)).bg(t.border))
                    .child(
                        div()
                            .h(px(20.))
                            .px(px(8.))
                            .rounded_full()
                            .bg(t.accent_tint_bg)
                            .border_1()
                            .border_color(t.accent_tint_border)
                            .flex()
                            .items_center()
                            .text_size(aera_ui::rem_px(11.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.accent)
                            .child("ACP Mock v1"),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .id("add-turns-btn")
                            .h(px(26.))
                            .px(px(10.))
                            .rounded_full()
                            .bg(t.control)
                            .border_1()
                            .border_color(t.border)
                            .flex()
                            .items_center()
                            .text_size(aera_ui::rem_px(12.))
                            .text_color(if is_streaming { t.dim } else { t.muted })
                            .when(!is_streaming, |d| {
                                d.cursor_pointer().hover(move |s| s.bg(hover_bg))
                            })
                            .child(format!("+3 turns ({block_count} blocks)"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.append_stress_history(cx);
                            })),
                    )
                    .child(
                        div()
                            .id("add-1k-tools-btn")
                            .h(px(26.))
                            .px(px(10.))
                            .rounded_full()
                            .bg(t.control)
                            .border_1()
                            .border_color(t.border)
                            .flex()
                            .items_center()
                            .text_size(aera_ui::rem_px(12.))
                            .text_color(if is_streaming { t.dim } else { t.muted })
                            .when(!is_streaming, |d| {
                                d.cursor_pointer().hover(move |s| s.bg(hover_bg))
                            })
                            .child("+1k tools")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.append_stress_tools(1000, cx);
                            })),
                    )
                    .child(
                        div()
                            .id("reset-btn")
                            .w(px(26.))
                            .h(px(26.))
                            .rounded_full()
                            .bg(t.control)
                            .border_1()
                            .border_color(t.border)
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(aera_ui::rem_px(13.))
                            .text_color(if is_streaming { t.dim } else { t.muted })
                            .when(!is_streaming, |d| {
                                d.cursor_pointer().hover(move |s| s.bg(hover_bg))
                            })
                            .child("↺")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.reset_demo(cx);
                            })),
                    ),
            )
            .into_any_element()
    }

    #[cfg(debug_assertions)]
    pub(super) fn render_subheader(
        &self,
        is_streaming: bool,
        status_text: SharedString,
    ) -> AnyElement {
        let t = &self.theme;
        div()
            .w_full()
            .min_w_0()
            .overflow_hidden()
            .h(px(36.))
            .px(px(18.))
            .bg(t.bg)
            .border_b_1()
            .border_color(t.border_subtle)
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(aera_ui::rem_px(16.))
                            .text_color(t.dim)
                            .child("‹"),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(aera_ui::rem_px(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.fg)
                            .child("Agent Client Protocol"),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(aera_ui::rem_px(13.))
                            .text_color(t.muted)
                            .child("Rust SDK v5 · GPUI"),
                    ),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .w(px(8.))
                            .h(px(8.))
                            .rounded_full()
                            .bg(if is_streaming {
                                t.accent
                            } else if self.acp.is_disconnected() {
                                t.danger
                            } else {
                                t.success
                            }),
                    )
                    .child(
                        div()
                            .id("status-label")
                            .text_size(aera_ui::rem_px(12.))
                            .text_color(t.muted)
                            .child(status_text),
                    ),
            )
            .into_any_element()
    }
}
