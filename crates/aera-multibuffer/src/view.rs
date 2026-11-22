use crate::display::DisplayMap;
use crate::element::{LINE_HEIGHT, MultiBufferElement, ShapeCache};
use crate::theme::MultiBufferTheme;
use gpui::{Context, IntoElement, Render, Window};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

pub struct MultiBufferView {
    pub display_map: Arc<DisplayMap>,
    pub theme: Arc<MultiBufferTheme>,
    pub current_scroll_y: f64,
    pub target_scroll_y: f64,
    pub cache: Rc<RefCell<ShapeCache>>,
    pub last_event_time: Option<Instant>,
    pub last_frame_time: Option<Instant>,
    pub is_dragging_scrollbar: bool,
    pub is_hovering_scrollbar: bool,
    pub scrollbar_drag_offset_y: f64,
    pub last_scroll_activity: Option<Instant>,
}

impl std::fmt::Debug for MultiBufferView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MultiBufferView")
            .field("current_scroll_y", &self.current_scroll_y)
            .field("target_scroll_y", &self.target_scroll_y)
            .field("total_display_lines", &self.display_map.total_display_lines())
            .finish_non_exhaustive()
    }
}

impl MultiBufferView {
    pub fn new(display_map: Arc<DisplayMap>, theme: Arc<MultiBufferTheme>) -> Self {
        Self {
            display_map,
            theme,
            current_scroll_y: 0.0,
            target_scroll_y: 0.0,
            cache: Rc::new(RefCell::new(ShapeCache::new())),
            last_event_time: None,
            last_frame_time: None,
            is_dragging_scrollbar: false,
            is_hovering_scrollbar: false,
            scrollbar_drag_offset_y: 0.0,
            last_scroll_activity: None,
        }
    }

    pub fn set_display_map(&mut self, display_map: Arc<DisplayMap>, cx: &mut Context<Self>) {
        self.display_map = display_map;
        self.cache.borrow_mut().clear();
        cx.notify();
    }

    pub fn set_theme(&mut self, theme: Arc<MultiBufferTheme>, cx: &mut Context<Self>) {
        self.theme = theme;
        self.cache.borrow_mut().clear();
        cx.notify();
    }

    pub fn toggle_collapse(&mut self, excerpt_idx: usize, cx: &mut Context<Self>) {
        let mut mb = (*self.display_map.multi_buffer).clone();
        mb.toggle_collapse(excerpt_idx);
        self.set_display_map(Arc::new(DisplayMap::new(mb)), cx);
    }

    pub fn are_all_collapsed(&self) -> bool {
        let excerpts = &self.display_map.multi_buffer.excerpts;
        !excerpts.is_empty() && excerpts.iter().all(|ex| ex.is_collapsed)
    }

    pub fn toggle_collapse_all(&mut self, cx: &mut Context<Self>) {
        let mut mb = (*self.display_map.multi_buffer).clone();
        if self.are_all_collapsed() {
            mb.expand_all();
        } else {
            mb.collapse_all();
        }
        self.set_display_map(Arc::new(DisplayMap::new(mb)), cx);
    }

    pub fn scroll_to_excerpt(&mut self, excerpt_idx: usize, cx: &mut Context<Self>) {
        if let Some(loc) = self.display_map.excerpt_locations.get(excerpt_idx) {
            let target = loc.display_range.start as f64 * f64::from(LINE_HEIGHT);
            self.target_scroll_y = target;
            self.current_scroll_y = target;
            self.last_frame_time = None;
            self.last_scroll_activity = Some(Instant::now());
            cx.notify();
        }
    }
}

impl Render for MultiBufferView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        MultiBufferElement {
            view: cx.entity().clone(),
            display_map: self.display_map.clone(),
            theme: self.theme.clone(),
            cache: self.cache.clone(),
        }
    }
}
