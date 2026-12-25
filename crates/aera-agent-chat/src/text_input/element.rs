use std::ops::Range;
use std::sync::Arc;

use aera_ui::TextInputTheme;
use aera_ui::text_input::element::{
    PrepaintTextSegment, TextSegmentLayout, TextSegmentLayoutCache, empty_wrapped_lines,
    paint_text_segment, prepaint_text_segment, request_text_segment_layout_with_cache,
};
use gpui::{
    App, Bounds, Element, ElementId, Entity, GlobalElementId, InspectorElementId, LayoutId, Pixels,
    Window,
};

use super::PromptInput;

#[derive(Clone, Debug)]
pub(super) enum Segment {
    Text {
        byte_range: Range<usize>,
    },
    Image {
        byte_offset: usize,
        attachment_ix: usize,
    },
    File {
        byte_offset: usize,
        attachment_ix: usize,
    },
}

#[derive(Clone, Copy, Debug)]
pub(super) struct AttachmentSegmentLayout {
    pub start: usize,
    pub end: usize,
    pub bounds: Bounds<Pixels>,
}

pub(super) struct TextSegmentElement {
    pub input: Entity<PromptInput>,
    pub shape_cache: TextSegmentLayoutCache,
    pub byte_range: Range<usize>,
    pub show_placeholder: bool,
    pub register_input_handler: bool,
    pub is_inline_caret: bool,
    pub segment_slot: usize,
}

impl Element for TextSegmentElement {
    type RequestLayoutState = ();
    type PrepaintState = PrepaintTextSegment;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let theme = TextInputTheme::global(cx);
        let input = self.input.read(cx);
        let layout_id = request_text_segment_layout_with_cache(
            &input.core.content,
            &input.core.placeholder,
            input.core.content_revision(),
            input.core.placeholder_revision(),
            &self.byte_range,
            self.show_placeholder,
            input.core.marked_range.as_ref(),
            &theme,
            &self.shape_cache,
            window,
        );
        (layout_id, ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _state: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let theme = TextInputTheme::global(cx);
        let prepaint = {
            let input = self.input.read(cx);
            prepaint_text_segment(
                &input.core.content,
                &input.core.placeholder,
                input.core.content_revision(),
                input.core.placeholder_revision(),
                &self.byte_range,
                self.show_placeholder,
                input.core.marked_range.as_ref(),
                &input.core.selected_range,
                input.core.cursor_offset(),
                bounds,
                &theme,
                &self.shape_cache,
                window,
            )
        };

        let seg_range = self.byte_range.clone();
        let lines = Arc::clone(&prepaint.lines);
        let line_height = prepaint.line_height;
        let slot = self.segment_slot;
        let is_inline_caret = self.is_inline_caret;
        self.input.update(cx, |inp, _| {
            if !is_inline_caret {
                let w = f32::from(bounds.size.width);
                if w > 1.0 {
                    inp.content_width = w;
                }
            }
            while inp.segment_layouts.len() <= slot {
                inp.segment_layouts.push(TextSegmentLayout {
                    range: 0..0,
                    lines: empty_wrapped_lines(),
                    bounds: Bounds::default(),
                    line_height,
                });
            }
            inp.segment_layouts[slot] = TextSegmentLayout {
                range: seg_range,
                lines,
                bounds,
                line_height,
            };
        });

        prepaint
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _state: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let (focus_handle, cursor_visible) = {
            let inp = self.input.read(cx);
            (inp.focus_handle.clone(), inp.core.cursor_visible)
        };
        let caret_visible = paint_text_segment(
            &self.input,
            &focus_handle,
            cursor_visible,
            self.register_input_handler,
            bounds,
            prepaint,
            window,
            cx,
        );
        if self.register_input_handler {
            let input = self.input.clone();
            window.on_mouse_event::<gpui::MouseMoveEvent>(move |ev, phase, window, cx| {
                if phase == gpui::DispatchPhase::Bubble && input.read(cx).core.is_selecting {
                    input.update(cx, |inp, cx| inp.on_mouse_move(ev, window, cx));
                }
            });
        }
        if let Some(caret_in_mask) = caret_visible
            && window.is_window_active()
            && focus_handle.is_focused(window)
        {
            let (was_visible, has_task) = {
                let inp = self.input.read(cx);
                let was_visible = inp.blink.is_visible();
                inp.blink.set_visible(caret_in_mask);
                (was_visible, inp.has_blink_task())
            };
            if caret_in_mask {
                if !was_visible || !has_task {
                    self.input
                        .update(cx, |inp, cx| inp.resume_blink(window, cx));
                }
            } else if has_task {
                self.input.update(cx, |inp, _| inp.pause_blink_if_active());
            }
        }
    }
}
