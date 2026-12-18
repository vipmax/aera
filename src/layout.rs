//! Pure panel-layout maths.
//!
//! Nothing in this module touches the UI toolkit, which keeps the resizing
//! rules easy to reason about and fully unit-testable.
//!
//! Terminology:
//! * a *spec* is what the user asked for (visibility and preferred width);
//! * a *frame* is what actually fits in the current viewport.
//!
//! Resolving specs into frames never mutates the specs, so a panel that was
//! squeezed by a small window springs back to its preferred width when the
//! window grows again.

/// Width of the draggable divider between two adjacent panels, in pixels.
pub const DIVIDER_WIDTH: f32 = 5.0;
/// Preferred width of a side panel before the user resizes it.
pub const DEFAULT_SIDE_WIDTH: f32 = 280.0;
/// A side panel is never narrower than this.
pub const MIN_SIDE_WIDTH: f32 = 180.0;
/// The center panel keeps at least this much room while it is visible.
pub const MIN_CENTER_WIDTH: f32 = 220.0;

/// One of the three workspace slots.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PanelId {
    Left,
    Center,
    Right,
}

impl PanelId {
    /// All slots in left-to-right order.
    pub const ALL: [Self; 3] = [Self::Left, Self::Center, Self::Right];

    /// Position of the slot in [`Self::ALL`], usable as an array index.
    pub const fn index(self) -> usize {
        self as usize
    }
}

/// What the user asked for a single slot.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PanelSpec {
    pub visible: bool,
    /// Preferred width. Only meaningful for side panels.
    pub width: f32,
}

/// The resolved geometry of a visible panel.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    /// Width the panel occupies, in pixels.
    pub width: f32,
    /// `true` when the panel stretches to fill leftover space (`flex: 1`)
    /// instead of using a fixed width.
    pub fill: bool,
}

/// The result of fitting all three panels into a viewport.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Layout {
    frames: [Option<Frame>; 3],
}

impl Layout {
    /// Fits `specs` into `viewport` pixels of width.
    pub fn resolve(specs: &[PanelSpec; 3], viewport: f32) -> Self {
        let [left, center, right] = *specs;
        let visible = visible_count(specs);
        let mut frames = [None; 3];
        if visible == 0 {
            return Self { frames };
        }

        let usable = (viewport - divider_space(visible)).max(0.0);
        let (left_w, center_w, right_w) = if center.visible {
            let budget = (usable - MIN_CENTER_WIDTH).max(0.0);
            let (l, r) = fit_sides(requested(left), requested(right), budget);
            (l, (usable - l - r).max(0.0), r)
        } else {
            match (left.visible, right.visible) {
                (true, true) => {
                    let max_right = (usable - MIN_SIDE_WIDTH).max(MIN_SIDE_WIDTH);
                    let r = requested(right).min(max_right);
                    ((usable - r).max(0.0), 0.0, r)
                }
                (true, false) => (usable, 0.0, 0.0),
                (false, true) => (0.0, 0.0, usable),
                (false, false) => (0.0, 0.0, 0.0),
            }
        };

        if left.visible {
            frames[PanelId::Left.index()] = Some(Frame {
                width: left_w,
                fill: !center.visible,
            });
        }
        if center.visible {
            frames[PanelId::Center.index()] = Some(Frame {
                width: center_w,
                fill: true,
            });
        }
        if right.visible {
            frames[PanelId::Right.index()] = Some(Frame {
                width: right_w,
                fill: !center.visible && !left.visible,
            });
        }
        Self { frames }
    }

    /// The frame of `id`, or `None` when the panel is hidden.
    pub fn frame(&self, id: PanelId) -> Option<Frame> {
        self.frames[id.index()]
    }

    /// `true` when every panel is hidden.
    pub fn is_empty(&self) -> bool {
        self.frames.iter().all(Option::is_none)
    }
}

/// The widest `id` may be dragged to without squeezing its neighbours below
/// their minimums. Always at least [`MIN_SIDE_WIDTH`].
pub fn max_side_width(specs: &[PanelSpec; 3], viewport: f32, id: PanelId) -> f32 {
    let layout = Layout::resolve(specs, viewport);
    let center_visible = specs[PanelId::Center.index()].visible;

    let reserve_for = |other: PanelId| -> f32 {
        if !specs[other.index()].visible {
            0.0
        } else if center_visible {
            layout.frame(other).map_or(0.0, |frame| frame.width)
        } else {
            MIN_SIDE_WIDTH
        }
    };
    let other_side = match id {
        PanelId::Left => reserve_for(PanelId::Right),
        PanelId::Right => reserve_for(PanelId::Left),
        PanelId::Center => 0.0,
    };
    let center_reserve = if center_visible {
        MIN_CENTER_WIDTH
    } else {
        0.0
    };
    let usable = viewport - divider_space(visible_count(specs));

    (usable - center_reserve - other_side).max(MIN_SIDE_WIDTH)
}

fn visible_count(specs: &[PanelSpec; 3]) -> u8 {
    specs.iter().map(|spec| u8::from(spec.visible)).sum()
}

fn divider_space(visible: u8) -> f32 {
    f32::from(visible.saturating_sub(1)) * DIVIDER_WIDTH
}

/// The width a panel wants, or zero when it is hidden.
fn requested(spec: PanelSpec) -> f32 {
    if spec.visible {
        spec.width.max(MIN_SIDE_WIDTH)
    } else {
        0.0
    }
}

/// Shrinks the side panels until they fit in `budget`, cutting the right one
/// first and spilling into the left one only after the right hit its minimum.
fn fit_sides(left: f32, right: f32, budget: f32) -> (f32, f32) {
    let excess = left + right - budget;
    if excess <= 0.0 {
        return (left, right);
    }
    let right_cut = excess.min((right - MIN_SIDE_WIDTH).max(0.0));
    let left_cut = (excess - right_cut).min((left - MIN_SIDE_WIDTH).max(0.0));
    (left - left_cut, right - right_cut)
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn spec(visible: bool, width: f32) -> PanelSpec {
        PanelSpec { visible, width }
    }

    fn specs(left: bool, center: bool, right: bool) -> [PanelSpec; 3] {
        [
            spec(left, DEFAULT_SIDE_WIDTH),
            spec(center, 0.0),
            spec(right, DEFAULT_SIDE_WIDTH),
        ]
    }

    fn width(layout: &Layout, id: PanelId) -> f32 {
        layout.frame(id).map_or(0.0, |frame| frame.width)
    }

    #[test]
    fn all_panels_fit_at_their_preferred_width() {
        let layout = Layout::resolve(&specs(true, true, true), 1160.0);
        assert_eq!(width(&layout, PanelId::Left), 280.0);
        assert_eq!(width(&layout, PanelId::Right), 280.0);
        assert_eq!(
            width(&layout, PanelId::Center),
            1160.0 - 2.0 * DIVIDER_WIDTH - 560.0
        );
        assert!(layout.frame(PanelId::Center).is_some_and(|f| f.fill));
        assert!(layout.frame(PanelId::Left).is_some_and(|f| !f.fill));
    }

    #[test]
    fn nothing_visible_is_empty() {
        let layout = Layout::resolve(&specs(false, false, false), 1000.0);
        assert!(layout.is_empty());
        assert!(PanelId::ALL.iter().all(|id| layout.frame(*id).is_none()));
    }

    #[test]
    fn right_panel_shrinks_before_the_left_one() {
        let layout = Layout::resolve(&specs(true, true, true), 700.0);
        assert_eq!(width(&layout, PanelId::Left), 280.0);
        assert_eq!(width(&layout, PanelId::Right), 190.0);
        assert_eq!(width(&layout, PanelId::Center), MIN_CENTER_WIDTH);
    }

    #[test]
    fn shrinking_spills_into_the_left_panel_once_right_is_at_minimum() {
        let layout = Layout::resolve(&specs(true, true, true), 600.0);
        assert_eq!(width(&layout, PanelId::Right), MIN_SIDE_WIDTH);
        assert_eq!(width(&layout, PanelId::Left), 190.0);
        assert_eq!(width(&layout, PanelId::Center), MIN_CENTER_WIDTH);
    }

    #[test]
    fn a_lone_panel_fills_the_viewport() {
        let cases = [
            (specs(true, false, false), PanelId::Left),
            (specs(false, true, false), PanelId::Center),
            (specs(false, false, true), PanelId::Right),
        ];
        for (s, id) in cases {
            let layout = Layout::resolve(&s, 1000.0);
            let frame = layout.frame(id).expect("the panel is visible");
            assert_eq!(frame.width, 1000.0);
            assert!(frame.fill);
        }
    }

    #[test]
    fn without_center_the_left_panel_fills_and_the_right_keeps_its_width() {
        let layout = Layout::resolve(&specs(true, false, true), 1000.0);
        assert_eq!(width(&layout, PanelId::Right), 280.0);
        assert_eq!(
            width(&layout, PanelId::Left),
            1000.0 - DIVIDER_WIDTH - 280.0
        );
        assert!(layout.frame(PanelId::Left).is_some_and(|f| f.fill));
        assert!(layout.frame(PanelId::Right).is_some_and(|f| !f.fill));
    }

    #[test]
    fn oversized_right_panel_leaves_room_for_the_left_one() {
        let mut s = specs(true, false, true);
        s[PanelId::Right.index()].width = 5000.0;
        let layout = Layout::resolve(&s, 1000.0);
        assert_eq!(width(&layout, PanelId::Left), MIN_SIDE_WIDTH);
    }

    #[test]
    fn frames_always_tile_the_viewport() {
        let combos = [
            (true, true, true),
            (true, true, false),
            (false, true, true),
            (true, false, true),
            (true, false, false),
            (false, true, false),
            (false, false, true),
        ];
        for (l, c, r) in combos {
            for preferred in [MIN_SIDE_WIDTH, DEFAULT_SIDE_WIDTH, 900.0, 5000.0] {
                let mut s = specs(l, c, r);
                s[PanelId::Left.index()].width = preferred;
                s[PanelId::Right.index()].width = preferred;
                let mut viewport = 720.0;
                while viewport <= 2400.0 {
                    let layout = Layout::resolve(&s, viewport);
                    let total: f32 = PanelId::ALL.iter().map(|id| width(&layout, *id)).sum();
                    let dividers = divider_space(visible_count(&s));
                    assert!(
                        (total + dividers - viewport).abs() < 1e-3,
                        "{l}/{c}/{r} at {viewport} with {preferred}: {total} + {dividers}"
                    );
                    for id in [PanelId::Left, PanelId::Right] {
                        if let Some(frame) = layout.frame(id).filter(|f| !f.fill) {
                            assert!(frame.width >= MIN_SIDE_WIDTH);
                        }
                    }
                    if c {
                        assert!(width(&layout, PanelId::Center) >= MIN_CENTER_WIDTH);
                    }
                    viewport += 13.0;
                }
            }
        }
    }

    #[test]
    fn max_side_width_reserves_room_for_the_center_and_the_other_side() {
        let all = specs(true, true, true);
        let expected = 1160.0 - 2.0 * DIVIDER_WIDTH - MIN_CENTER_WIDTH - 280.0;
        assert_eq!(max_side_width(&all, 1160.0, PanelId::Left), expected);
        assert_eq!(max_side_width(&all, 1160.0, PanelId::Right), expected);

        let sides_only = specs(true, false, true);
        assert_eq!(
            max_side_width(&sides_only, 1160.0, PanelId::Right),
            1160.0 - DIVIDER_WIDTH - MIN_SIDE_WIDTH
        );

        let left_and_center = specs(true, true, false);
        assert_eq!(
            max_side_width(&left_and_center, 1160.0, PanelId::Left),
            1160.0 - DIVIDER_WIDTH - MIN_CENTER_WIDTH
        );
    }

    #[test]
    fn max_side_width_never_drops_below_the_minimum() {
        assert_eq!(
            max_side_width(&specs(true, true, true), 100.0, PanelId::Left),
            MIN_SIDE_WIDTH
        );
    }
}
