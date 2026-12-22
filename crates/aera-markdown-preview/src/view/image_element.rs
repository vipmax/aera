use std::time::Instant;

#[allow(clippy::wildcard_imports)]
use super::*;

pub(super) fn fit_image_size(
    img_w: f32,
    img_h: f32,
    max_w: f32,
    max_h: f32,
) -> gpui::Size<gpui::Pixels> {
    if img_w <= 0.0 || img_h <= 0.0 {
        return size(px(0.0), px(0.0));
    }
    let scale_w = if max_w > 0.0 {
        (max_w / img_w).min(1.0)
    } else {
        1.0
    };
    let scale_h = if max_h > 0.0 {
        (max_h / img_h).min(1.0)
    } else {
        1.0
    };
    let scale = scale_w.min(scale_h);
    size(
        px((img_w * scale).round().max(1.0)),
        px((img_h * scale).round().max(1.0)),
    )
}

pub(super) struct MarkdownImageState {
    frame_index: usize,
    last_frame_time: Option<Instant>,
    started_loading: Option<(Instant, Task<()>)>,
}

pub(super) struct MarkdownImageLayoutState {
    frame_index: usize,
    image: Option<Arc<RenderImage>>,
    replacement: Option<AnyElement>,
}

pub(super) struct MarkdownImageElement {
    pub(super) id: ElementId,
    pub(super) source: MarkdownImageSource,
    pub(super) image_cache: Entity<MarkdownImageCache>,
    pub(super) max_doc_width: f32,
    pub(super) max_height: f32,
    pub(super) has_caption: bool,
    pub(super) loading: Box<dyn Fn() -> AnyElement>,
    pub(super) fallback: Box<dyn Fn() -> AnyElement>,
}

impl Element for MarkdownImageElement {
    type RequestLayoutState = MarkdownImageLayoutState;
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        global_id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let view_id = window.current_view();
        let load_result = self.image_cache.update(cx, |cache, cx| {
            cache.load_for_view(&self.source, view_id, cx)
        });

        window.with_optional_element_state(global_id, |state, window| {
            let mut state = state.map(|s| {
                s.unwrap_or(MarkdownImageState {
                    frame_index: 0,
                    last_frame_time: None,
                    started_loading: None,
                })
            });

            let mut frame_index = state.as_ref().map_or(0, |s| s.frame_index);
            let mut layout_state = MarkdownImageLayoutState {
                frame_index,
                image: None,
                replacement: None,
            };

            let layout_id = match load_result {
                Some(Ok(data)) if data.frame_count() > 0 => {
                    let frame_count = data.frame_count();
                    let max_frame = frame_count.saturating_sub(1);
                    if let Some(st) = &mut state {
                        st.started_loading = None;
                        st.frame_index = st.frame_index.min(max_frame);
                        if frame_count > 1 && !cx.reduce_motion() {
                            if window.is_window_active() {
                                let now = Instant::now();
                                if let Some(last) = st.last_frame_time {
                                    let elapsed = now - last;
                                    let delay = Duration::from(data.delay(st.frame_index));
                                    if elapsed >= delay {
                                        st.frame_index = (st.frame_index + 1) % frame_count;
                                        st.last_frame_time = now
                                            .checked_sub(elapsed.saturating_sub(delay))
                                            .or(Some(now));
                                    }
                                } else {
                                    st.last_frame_time = Some(now);
                                }
                                window.request_animation_frame();
                            } else {
                                st.last_frame_time = None;
                            }
                        } else {
                            st.last_frame_time = None;
                        }
                        frame_index = st.frame_index;
                    }

                    let img_size = data.size(frame_index);
                    #[allow(clippy::cast_precision_loss)]
                    let img_w = img_size.width.0 as f32;
                    #[allow(clippy::cast_precision_loss)]
                    let img_h = img_size.height.0 as f32;
                    let max_doc_width = self.max_doc_width;
                    let max_height = self.max_height;

                    layout_state.frame_index = frame_index;
                    layout_state.image = Some(data);

                    window.request_measured_layout(
                        Style::default(),
                        move |known, available, _window, _cx| {
                            let limit_w = match (known.width, available.width) {
                                (Some(w), _) | (None, AvailableSpace::Definite(w)) => f32::from(w),
                                (None, AvailableSpace::MaxContent | AvailableSpace::MinContent) => {
                                    max_doc_width
                                }
                            };
                            let limit_h = match (known.height, available.height) {
                                (Some(h), _) | (None, AvailableSpace::Definite(h)) => {
                                    f32::from(h).min(max_height)
                                }
                                (None, AvailableSpace::MaxContent | AvailableSpace::MinContent) => {
                                    max_height
                                }
                            };
                            fit_image_size(img_w, img_h, limit_w, limit_h)
                        },
                    )
                }
                Some(Ok(_) | Err(_)) => {
                    if let Some(st) = &mut state {
                        st.started_loading = None;
                    }
                    let mut el = (self.fallback)();
                    let child_id = el.request_layout(window, cx);
                    layout_state.replacement = Some(el);
                    window.request_layout(Style::default(), [child_id], cx)
                }
                None => {
                    let mut replacement_id = None;
                    if let Some(st) = &mut state {
                        if let Some((started_at, _)) = st.started_loading {
                            if started_at.elapsed() >= IMAGE_LOADING_DELAY {
                                let mut el = (self.loading)();
                                replacement_id = Some(el.request_layout(window, cx));
                                layout_state.replacement = Some(el);
                            }
                        } else {
                            let current_view = window.current_view();
                            let task = window.spawn(cx, async move |cx| {
                                cx.background_executor().timer(IMAGE_LOADING_DELAY).await;
                                let _ = cx.update(move |_, cx| {
                                    cx.notify(current_view);
                                });
                            });
                            st.started_loading = Some((Instant::now(), task));
                        }
                    }
                    window.request_layout(Style::default(), replacement_id, cx)
                }
            };

            ((layout_id, layout_state), state)
        })
    }

    fn prepaint(
        &mut self,
        _global_id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<gpui::Pixels>,
        request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        if let Some(replacement) = &mut request_layout.replacement {
            replacement.prepaint(window, cx);
        }
    }

    fn paint(
        &mut self,
        _global_id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<gpui::Pixels>,
        request_layout: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(data) = request_layout.image.clone() {
            let image_size = data.size(request_layout.frame_index);
            let paint_bounds = ObjectFit::Contain.get_bounds(bounds, image_size);
            let corner_radii = if self.has_caption {
                Corners {
                    top_left: px(7.0),
                    top_right: px(7.0),
                    bottom_left: px(0.0),
                    bottom_right: px(0.0),
                }
            } else {
                Corners::all(px(7.0))
            };
            let _ = window.paint_image(
                bounds,
                paint_bounds,
                corner_radii,
                data,
                request_layout.frame_index,
                false,
            );
        } else if let Some(replacement) = &mut request_layout.replacement {
            replacement.paint(window, cx);
        }
    }
}
