use std::ops::Range;
use std::sync::Arc;

use aera_ui::TextInputTheme;
use aera_ui::text_input::element::{
    PrepaintTextSegment, TextSegmentLayout, paint_text_segment, prepaint_text_segment,
    request_text_segment_layout,
};
use gpui::{
    App, Bounds, Element, ElementId, Entity, GlobalElementId, InspectorElementId, LayoutId, Pixels,
    SharedString, Window,
};

use super::PromptInput;

#[derive(Clone, Debug)]
pub(super) enum Segment {
    Text { byte_range: Range<usize> },
    Image { byte_offset: usize, image_ix: usize },
}

pub(super) struct TextSegmentElement {
    pub input: Entity<PromptInput>,
    pub byte_range: Range<usize>,
    pub show_placeholder: bool,
    pub register_input_handler: bool,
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
        let (display_text, color): (SharedString, gpui::Hsla) = if self.show_placeholder {
            (input.core.placeholder.clone(), theme.placeholder)
        } else {
            (
                input.core.content[self.byte_range.clone()]
                    .to_string()
                    .into(),
                theme.text,
            )
        };
        let layout_id = request_text_segment_layout(display_text, color, window);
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
                &self.byte_range,
                self.show_placeholder,
                input.core.marked_range.as_ref(),
                &input.core.selected_range,
                input.core.cursor_offset(),
                bounds,
                &theme,
                window,
            )
        };

        let seg_range = self.byte_range.clone();
        let lines = Arc::clone(&prepaint.lines);
        let line_height = prepaint.line_height;
        let slot = self.segment_slot;
        self.input.update(cx, |inp, _| {
            while inp.segment_layouts.len() <= slot {
                inp.segment_layouts.push(TextSegmentLayout {
                    range: 0..0,
                    lines: Arc::new(Vec::new()),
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
        paint_text_segment(
            &self.input,
            &focus_handle,
            cursor_visible,
            self.register_input_handler,
            bounds,
            prepaint,
            window,
            cx,
        );
    }
}
