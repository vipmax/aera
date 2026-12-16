//! Workspace state: which panels are shown, what they contain and how they
//! are being resized.
//!
//! This is plain data plus rules. It knows nothing about windows or
//! rendering, so every behaviour here is covered by unit tests.

use std::cell::Cell;
#[cfg(test)]
use std::path::Path;
use std::rc::Rc;

use gpui::{Bounds, Pixels, UniformListScrollHandle};

use crate::content::PanelContent;
use crate::layout::{
    DEFAULT_SIDE_WIDTH, Layout, MIN_SIDE_WIDTH, PanelId, PanelSpec, max_side_width,
};
#[cfg(test)]
use crate::storage::Database;
use crate::storage::{AppDatabase, SavedPanel};

/// Per-panel UI state.
#[derive(Debug)]
pub struct PanelState {
    pub visible: bool,
    /// Preferred width; the width actually used may be smaller, see [`Layout`].
    pub width: f32,
    pub content: Option<PanelContent>,
    pub scroll_handle: UniformListScrollHandle,
    pub selected_index: Option<usize>,
    pub header_title_bounds: Rc<Cell<Bounds<Pixels>>>,
}

impl Default for PanelState {
    fn default() -> Self {
        Self {
            visible: true,
            width: DEFAULT_SIDE_WIDTH,
            content: None,
            scroll_handle: UniformListScrollHandle::new(),
            selected_index: None,
            header_title_bounds: Rc::new(Cell::new(Bounds::default())),
        }
    }
}

/// Which visible panel currently shows each kind of content.
#[derive(Clone, Copy, Debug, Default)]
pub struct Occupancy([Option<PanelId>; PanelContent::COUNT]);

impl Occupancy {
    /// The panel showing `content`, if any.
    pub fn of(self, content: PanelContent) -> Option<PanelId> {
        self.0[content.index()]
    }
}

/// A draggable divider between two panels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Divider {
    /// Resizes the left panel.
    Left,
    /// Resizes the right panel.
    Right,
}

impl Divider {
    /// The divider placed right after `panel` when another panel follows it.
    pub fn after(panel: PanelId, center_visible: bool) -> Self {
        match panel {
            PanelId::Left if center_visible => Self::Left,
            _ => Self::Right,
        }
    }

    /// The panel this divider resizes.
    pub const fn panel(self) -> PanelId {
        match self {
            Self::Left => PanelId::Left,
            Self::Right => PanelId::Right,
        }
    }

    /// Dragging right widens the left panel but narrows the right one.
    const fn direction(self) -> f32 {
        match self {
            Self::Left => 1.0,
            Self::Right => -1.0,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct DragState {
    divider: Divider,
    start_x: f32,
    start_width: f32,
}

/// The three panels plus the drag in progress, if any.
#[derive(Debug, Default)]
pub struct Workspace {
    panels: [PanelState; 3],
    drag: Option<DragState>,
    db: Option<AppDatabase>,
}

impl Workspace {
    pub fn panel(&self, id: PanelId) -> &PanelState {
        &self.panels[id.index()]
    }

    fn panel_mut(&mut self, id: PanelId) -> &mut PanelState {
        &mut self.panels[id.index()]
    }

    fn specs(&self) -> [PanelSpec; 3] {
        PanelId::ALL.map(|id| {
            let panel = self.panel(id);
            PanelSpec {
                visible: panel.visible,
                width: panel.width,
            }
        })
    }

    /// Fits the panels into a viewport of `viewport` pixels.
    pub fn layout(&self, viewport: f32) -> Layout {
        Layout::resolve(&self.specs(), viewport)
    }

    pub fn is_center_visible(&self) -> bool {
        self.panel(PanelId::Center).visible
    }

    pub fn toggle(&mut self, id: PanelId) {
        let panel = self.panel_mut(id);
        panel.visible = !panel.visible;
    }

    pub fn hide(&mut self, id: PanelId) {
        self.panel_mut(id).visible = false;
    }

    /// Shows every panel and restores the default side widths.
    pub fn show_all(&mut self) {
        for panel in &mut self.panels {
            panel.visible = true;
            panel.width = DEFAULT_SIDE_WIDTH;
        }
    }

    pub fn select_content(&mut self, id: PanelId, content: PanelContent) {
        self.panel_mut(id).content = Some(content);
    }

    pub fn clear_content(&mut self, id: PanelId) {
        self.panel_mut(id).content = None;
    }

    pub fn select_item(&mut self, id: PanelId, index: usize) {
        self.panel_mut(id).selected_index = Some(index);
    }

    /// Maps every kind of content to the first visible panel showing it.
    pub fn occupancy(&self) -> Occupancy {
        let mut occupancy = Occupancy::default();
        for id in PanelId::ALL {
            let panel = self.panel(id);
            if let Some(content) = panel.content.filter(|_| panel.visible) {
                occupancy.0[content.index()].get_or_insert(id);
            }
        }
        occupancy
    }

    pub fn is_dragging(&self) -> bool {
        self.drag.is_some()
    }

    pub fn is_dragging_divider(&self, divider: Divider) -> bool {
        self.drag.is_some_and(|drag| drag.divider == divider)
    }

    /// Starts resizing from the panel's *current* on-screen width, so a panel
    /// that was squeezed by a small window does not jump.
    pub fn begin_drag(&mut self, divider: Divider, x: f32, viewport: f32) {
        let id = divider.panel();
        let start_width = self
            .layout(viewport)
            .frame(id)
            .map_or(self.panel(id).width, |frame| frame.width);
        self.drag = Some(DragState {
            divider,
            start_x: x,
            start_width,
        });
    }

    /// Applies the pointer position `x` to the dragged panel.
    ///
    /// Returns `true` when the panel width changed, i.e. a redraw is needed.
    pub fn update_drag(&mut self, x: f32, viewport: f32) -> bool {
        let Some(drag) = self.drag else {
            return false;
        };
        if !x.is_finite() || !viewport.is_finite() {
            return false;
        }
        let id = drag.divider.panel();
        let max_width = max_side_width(&self.specs(), viewport, id);
        let delta = x - drag.start_x;
        let next_width = (drag.start_width + drag.divider.direction() * delta)
            .max(MIN_SIDE_WIDTH)
            .min(max_width);
        let panel = self.panel_mut(id);
        if (panel.width - next_width).abs() < 1e-3 {
            return false;
        }
        panel.width = next_width;
        true
    }

    /// Ends the drag. Returns `true` when one was in progress.
    pub fn end_drag(&mut self) -> bool {
        self.drag.take().is_some()
    }

    /// Builds a [`Workspace`] from startup snapshot panels and attaches `db` for future saves.
    pub fn from_startup(panels: Option<[SavedPanel; 3]>, db: Option<AppDatabase>) -> Self {
        let mut workspace = panels.map_or_else(Self::default, Self::from_saved);
        workspace.db = db;
        workspace
    }

    /// Persists the workspace state into its attached [`AppDatabase`] without blocking the UI.
    /// No-op for an unattached [`Workspace::default`].
    pub fn save(&self) {
        if let Some(db) = &self.db {
            db.save_panels(&self.to_saved());
        }
    }

    #[cfg(test)]
    pub fn flush(&self) {
        if let Some(db) = &self.db {
            db.flush();
        }
    }

    #[cfg(test)]
    pub fn load_from(path: &Path) -> Self {
        let db = AppDatabase::open(path).ok();
        let panels = db.as_ref().and_then(|db| db.load_startup_snapshot().panels);
        Self::from_startup(panels, db)
    }

    #[cfg(test)]
    pub fn save_to(&self, path: &Path) -> rusqlite::Result<()> {
        let mut db = Database::open(path)?;
        db.save_panels(&self.to_saved())
    }

    fn to_saved(&self) -> [SavedPanel; 3] {
        PanelId::ALL.map(|id| {
            let panel = self.panel(id);
            SavedPanel {
                visible: panel.visible,
                width: panel.width,
                content: panel.content,
            }
        })
    }

    fn from_saved(saved: [SavedPanel; 3]) -> Self {
        let mut workspace = Self::default();
        for (slot, saved_panel) in saved.into_iter().enumerate() {
            let width = if saved_panel.width.is_finite() {
                saved_panel.width.max(MIN_SIDE_WIDTH)
            } else {
                DEFAULT_SIDE_WIDTH
            };
            workspace.panels[slot].visible = saved_panel.visible;
            workspace.panels[slot].width = width;
            workspace.panels[slot].content = saved_panel.content;
        }
        workspace
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::{DIVIDER_WIDTH, MIN_CENTER_WIDTH};

    const VIEWPORT: f32 = 1160.0;

    #[test]
    fn starts_with_everything_visible_and_empty() {
        let workspace = Workspace::default();
        for id in PanelId::ALL {
            let panel = workspace.panel(id);
            assert!(panel.visible);
            assert!(panel.content.is_none());
            assert!(panel.selected_index.is_none());
            assert_eq!(panel.width, DEFAULT_SIDE_WIDTH);
        }
        assert!(!workspace.layout(VIEWPORT).is_empty());
    }

    #[test]
    fn toggle_flips_visibility() {
        let mut workspace = Workspace::default();
        workspace.toggle(PanelId::Center);
        assert!(!workspace.is_center_visible());
        assert!(workspace.layout(VIEWPORT).frame(PanelId::Center).is_none());
        workspace.toggle(PanelId::Center);
        assert!(workspace.is_center_visible());
    }

    #[test]
    fn hide_is_idempotent() {
        let mut workspace = Workspace::default();
        workspace.hide(PanelId::Right);
        assert!(!workspace.panel(PanelId::Right).visible);
        workspace.hide(PanelId::Right);
        assert!(!workspace.panel(PanelId::Right).visible);
    }

    #[test]
    fn hiding_everything_yields_an_empty_layout_and_show_all_recovers() {
        let mut workspace = Workspace::default();
        for id in PanelId::ALL {
            workspace.toggle(id);
        }
        assert!(workspace.layout(VIEWPORT).is_empty());

        workspace.panel_mut(PanelId::Left).width = 400.0;
        workspace.show_all();
        assert!(!workspace.layout(VIEWPORT).is_empty());
        assert_eq!(workspace.panel(PanelId::Left).width, DEFAULT_SIDE_WIDTH);
    }

    #[test]
    fn content_can_be_selected_and_cleared() {
        let mut workspace = Workspace::default();
        workspace.select_content(PanelId::Left, PanelContent::Files);
        assert_eq!(
            workspace.panel(PanelId::Left).content,
            Some(PanelContent::Files)
        );
        workspace.clear_content(PanelId::Left);
        assert_eq!(workspace.panel(PanelId::Left).content, None);
    }

    #[test]
    fn occupancy_ignores_hidden_panels_and_prefers_the_leftmost() {
        let mut workspace = Workspace::default();
        workspace.select_content(PanelId::Center, PanelContent::Editor);
        workspace.select_content(PanelId::Right, PanelContent::Editor);
        workspace.select_content(PanelId::Right, PanelContent::Terminal);
        workspace.select_content(PanelId::Left, PanelContent::Editor);
        let occupancy = workspace.occupancy();
        assert_eq!(occupancy.of(PanelContent::Editor), Some(PanelId::Left));
        assert_eq!(occupancy.of(PanelContent::Terminal), Some(PanelId::Right));
        assert_eq!(occupancy.of(PanelContent::Files), None);

        workspace.toggle(PanelId::Left);
        assert_eq!(
            workspace.occupancy().of(PanelContent::Editor),
            Some(PanelId::Center)
        );
    }

    #[test]
    fn divider_after_picks_the_panel_it_should_resize() {
        assert_eq!(Divider::after(PanelId::Left, true), Divider::Left);
        assert_eq!(Divider::after(PanelId::Left, false), Divider::Right);
        assert_eq!(Divider::after(PanelId::Center, true), Divider::Right);
    }

    #[test]
    fn dragging_the_left_divider_resizes_the_left_panel() {
        let mut workspace = Workspace::default();
        workspace.begin_drag(Divider::Left, 280.0, VIEWPORT);
        assert!(workspace.is_dragging_divider(Divider::Left));
        assert!(!workspace.is_dragging_divider(Divider::Right));

        assert!(workspace.update_drag(330.0, VIEWPORT));
        assert_eq!(workspace.panel(PanelId::Left).width, 330.0);
        assert!(workspace.update_drag(200.0, VIEWPORT));
        assert_eq!(workspace.panel(PanelId::Left).width, 200.0);
    }

    #[test]
    fn dragging_the_right_divider_moves_inversely() {
        let mut workspace = Workspace::default();
        workspace.begin_drag(Divider::Right, 800.0, VIEWPORT);
        workspace.update_drag(750.0, VIEWPORT);
        assert_eq!(workspace.panel(PanelId::Right).width, 330.0);
    }

    #[test]
    fn drag_is_clamped_to_the_allowed_range() {
        let mut workspace = Workspace::default();
        workspace.begin_drag(Divider::Left, 0.0, VIEWPORT);

        workspace.update_drag(-10_000.0, VIEWPORT);
        assert_eq!(workspace.panel(PanelId::Left).width, MIN_SIDE_WIDTH);

        workspace.update_drag(10_000.0, VIEWPORT);
        let expected = VIEWPORT - 2.0 * DIVIDER_WIDTH - MIN_CENTER_WIDTH - DEFAULT_SIDE_WIDTH;
        assert_eq!(workspace.panel(PanelId::Left).width, expected);
    }

    #[test]
    fn drag_starts_from_the_squeezed_width() {
        let mut workspace = Workspace::default();
        // At 700px the right panel is squeezed from 280 to 190.
        workspace.begin_drag(Divider::Right, 500.0, 700.0);
        workspace.update_drag(500.0, 700.0);
        assert_eq!(workspace.panel(PanelId::Right).width, 190.0);
    }

    #[test]
    fn update_and_end_without_a_drag_are_no_ops() {
        let mut workspace = Workspace::default();
        assert!(!workspace.update_drag(100.0, VIEWPORT));
        assert!(!workspace.end_drag());
        assert_eq!(workspace.panel(PanelId::Left).width, DEFAULT_SIDE_WIDTH);

        workspace.begin_drag(Divider::Left, 0.0, VIEWPORT);
        assert!(workspace.is_dragging());
        assert!(workspace.end_drag());
        assert!(!workspace.is_dragging());
    }

    #[test]
    fn saves_and_restores_panel_visibility_widths_and_content() {
        let dir = std::env::temp_dir().join(format!("aera-ws-test-{}", std::process::id()));
        let path = dir.join("aera.db");
        let _ = std::fs::remove_dir_all(&dir);

        let mut workspace = Workspace::default();
        workspace.toggle(PanelId::Center);
        workspace.select_content(PanelId::Left, PanelContent::Files);
        workspace.select_content(PanelId::Right, PanelContent::Agent);
        workspace.panel_mut(PanelId::Left).width = 340.0;
        workspace.panel_mut(PanelId::Right).width = 410.0;

        workspace.save_to(&path).expect("save succeeds");
        let loaded = Workspace::load_from(&path);

        assert!(loaded.panel(PanelId::Left).visible);
        assert!(!loaded.panel(PanelId::Center).visible);
        assert!(loaded.panel(PanelId::Right).visible);
        assert_eq!(loaded.panel(PanelId::Left).width, 340.0);
        assert_eq!(loaded.panel(PanelId::Right).width, 410.0);
        assert_eq!(
            loaded.panel(PanelId::Left).content,
            Some(PanelContent::Files)
        );
        assert_eq!(loaded.panel(PanelId::Center).content, None);
        assert_eq!(
            loaded.panel(PanelId::Right).content,
            Some(PanelContent::Agent)
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn invalid_saved_file_falls_back_to_default() {
        let dir = std::env::temp_dir().join(format!("aera-ws-bad-{}", std::process::id()));
        let path = dir.join("aera.db");
        let _ = std::fs::create_dir_all(&dir);
        std::fs::write(&path, "not a sqlite database").expect("write");

        let loaded = Workspace::load_from(&path);
        assert!(loaded.panel(PanelId::Left).visible);
        assert_eq!(loaded.panel(PanelId::Left).width, DEFAULT_SIDE_WIDTH);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn saved_widths_are_clamped_to_minimum() {
        let saved = [
            SavedPanel {
                visible: true,
                width: 12.0,
                content: None,
            },
            SavedPanel {
                visible: false,
                width: f32::NAN,
                content: None,
            },
            SavedPanel {
                visible: true,
                width: 320.0,
                content: None,
            },
        ];
        let loaded = Workspace::from_saved(saved);
        assert_eq!(loaded.panel(PanelId::Left).width, MIN_SIDE_WIDTH);
        assert_eq!(loaded.panel(PanelId::Center).width, DEFAULT_SIDE_WIDTH);
        assert_eq!(loaded.panel(PanelId::Right).width, 320.0);
    }

    #[test]
    fn save_persists_only_to_attached_db_path() {
        let dir = std::env::temp_dir().join(format!("aera-ws-attached-{}", std::process::id()));
        let path = dir.join("aera.db");
        let _ = std::fs::remove_dir_all(&dir);

        // Unattached default workspace must be a no-op on `save()`.
        let mut unattached = Workspace::default();
        assert!(unattached.db.is_none());
        unattached.select_content(PanelId::Center, PanelContent::Editor);
        unattached.save();

        // Attached workspace persists changes made after loading (even when DB didn't exist yet).
        let mut attached = Workspace::load_from(&path);
        assert!(attached.db.is_some());
        attached.select_content(PanelId::Left, PanelContent::Agent);
        attached.save();
        attached.flush();

        let reloaded = Workspace::load_from(&path);
        assert_eq!(
            reloaded.panel(PanelId::Left).content,
            Some(PanelContent::Agent)
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
