use std::path::{Path, PathBuf};
use std::time::Instant;

use gpui::{Bounds, Pixels, WindowBounds, point, px, size};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// How quickly a zoom settles: most of the way within 0.2 s, all of it within 0.4 s.
const ZOOM_SPEED: f32 = 21.0;
/// Close enough to the goal: less than half a pixel, even in a large window.
const ZOOM_SETTLED: f32 = 0.0003;

/// A space on its way between its card in the overview (`0.0`) and the whole window (`1.0`).
///
/// It moves like a critically damped spring, starting and stopping softly. When it is sent the other
/// way halfway through, it keeps its momentum instead of jumping.
#[derive(Clone, Debug)]
struct SpaceZoom {
    space_id: Uuid,
    from: f32,
    /// Speed it had at `from`, per second.
    speed: f32,
    goal: f32,
    since: Instant,
}

impl SpaceZoom {
    /// Where it is, and how fast it moves.
    fn state(&self, now: Instant) -> (f32, f32) {
        let t = now.saturating_duration_since(self.since).as_secs_f32();
        let offset = self.from - self.goal;
        let push = self.speed + ZOOM_SPEED * offset;
        let fade = (-ZOOM_SPEED * t).exp();
        let left = (offset + push * t) * fade;
        (
            (self.goal + left).clamp(0.0, 1.0),
            push * fade - ZOOM_SPEED * left,
        )
    }

    fn head_for(&mut self, goal: f32, now: Instant) {
        if self.goal != goal {
            (self.from, self.speed) = self.state(now);
            self.goal = goal;
            self.since = now;
        }
    }

    fn is_settled(&self, now: Instant) -> bool {
        let (at, speed) = self.state(now);
        (at - self.goal).abs() < ZOOM_SETTLED && speed.abs() < ZOOM_SETTLED * ZOOM_SPEED * 2.0
    }
}

/// The spaces that are moving right now. Usually that is one. When another space is chosen while the
/// previous one is still on its way to its card, both move at the same time.
#[derive(Clone, Debug, Default)]
pub struct SpaceZooms(Vec<SpaceZoom>);

impl SpaceZooms {
    /// Shrink the space that fills the window to its card.
    pub fn shrink(&mut self, space_id: Uuid, now: Instant) {
        self.send(space_id, 1.0, 0.0, now);
    }

    /// Let a card grow until it fills the window. Whatever else is moving returns to its card.
    pub fn grow(&mut self, space_id: Uuid, now: Instant) {
        self.send(space_id, 0.0, 1.0, now);
    }

    fn send(&mut self, space_id: Uuid, start: f32, goal: f32, now: Instant) {
        for zoom in &mut self.0 {
            zoom.head_for(0.0, now);
        }
        let mut zoom = match self.0.iter().position(|z| z.space_id == space_id) {
            Some(idx) => self.0.remove(idx),
            None => SpaceZoom {
                space_id,
                from: start,
                speed: 0.0,
                goal,
                since: now,
            },
        };
        zoom.head_for(goal, now);
        // Drawn last, on top of the others.
        self.0.push(zoom);
    }

    /// Drop what has arrived.
    pub fn advance(&mut self, now: Instant) {
        let window_filled = self.0.iter().any(|z| z.goal == 1.0 && z.is_settled(now));
        self.0.retain(|z| !window_filled && !z.is_settled(now));
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }

    /// `(space, how much of the way to the full window)` from back to front.
    pub fn frames(&self, now: Instant) -> Vec<(Uuid, f32)> {
        self.0
            .iter()
            .map(|z| (z.space_id, z.state(now).0))
            .collect()
    }
}

/// Screen-space rectangle in logical pixels used for exact Hero Zoom interpolation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HeroRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl HeroRect {
    pub fn full_window(win_w: f32, win_h: f32) -> Self {
        Self {
            x: 0.0,
            y: 0.0,
            w: win_w.max(1.0),
            h: win_h.max(1.0),
        }
    }

    #[inline]
    pub fn lerp(card: Self, full: Self, openness: f32) -> Self {
        let s = openness.clamp(0.0, 1.0);
        Self {
            x: card.x + (full.x - card.x) * s,
            y: card.y + (full.y - card.y) * s,
            w: card.w + (full.w - card.w) * s,
            h: card.h + (full.h - card.h) * s,
        }
    }
}

/// Deterministic responsive layout for the full-window Spaces Overview grid.
/// Shared verbatim by both the Overview grid renderer and the Hero Zoom overlay
/// so every card aligns to 0.0px error at animation start/end.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OverviewGridLayout {
    pub header_h: f32,
    pub pad_x: f32,
    pub pad_top: f32,
    pub gap_x: f32,
    pub gap_y: f32,
    pub caption_h: f32,
    pub cols: usize,
    pub card_w: f32,
    pub card_h: f32,
}

impl OverviewGridLayout {
    pub fn compute(win_w: f32, win_h: f32) -> Self {
        let header_h = 44.0_f32;
        let pad_x = 32.0_f32;
        let pad_top = 20.0_f32;
        let gap_x = 24.0_f32;
        let gap_y = 26.0_f32;
        let caption_h = 28.0_f32;

        let cols: usize = if win_w >= 1320.0 {
            4
        } else if win_w >= 940.0 {
            3
        } else if win_w >= 620.0 {
            2
        } else {
            1
        };

        let avail_w = (win_w - pad_x * 2.0).max(240.0);
        // A card does not grow beyond this. A very wide window gets more of them in a row instead, so
        // that the row always reaches from edge to edge.
        const MAX_CARD_W: f32 = 480.0;
        let filled = ((avail_w + gap_x) / (MAX_CARD_W + gap_x)).ceil() as usize;
        let cols = cols.max(filled);
        let card_w = ((avail_w - gap_x * (cols.saturating_sub(1) as f32)) / (cols as f32))
            .floor()
            .clamp(220.0, MAX_CARD_W);
        // Match the live window's aspect ratio so shrinking/expanding has zero stretch distortion.
        let aspect = (win_w / win_h.max(1.0)).clamp(1.48, 1.98);
        let card_h = (card_w / aspect).round().clamp(145.0, 330.0);

        Self {
            header_h,
            pad_x,
            pad_top,
            gap_x,
            gap_y,
            caption_h,
            cols,
            card_w,
            card_h,
        }
    }

    /// Exact viewport-space rectangle of the `idx`-th Space thumbnail card.
    /// `scroll_offset_y` is `f32::from(scroll_handle.offset().y)` (0 or negative when scrolled down).
    pub fn card_rect(&self, idx: usize, scroll_offset_y: f32) -> HeroRect {
        let col = idx % self.cols.max(1);
        let row = idx / self.cols.max(1);
        let x = self.pad_x + (col as f32) * (self.card_w + self.gap_x);
        let y = self.header_h
            + self.pad_top
            + (row as f32) * (self.card_h + self.caption_h + self.gap_y)
            + scroll_offset_y;
        HeroRect {
            x,
            y,
            w: self.card_w,
            h: self.card_h,
        }
    }
}

/// Pure ego-lite `⌥ S` hold-cycle-release interaction state machine.
///
/// Matches the exact 3-mode behavior:
/// 1. Quick tap `⌥S` from Terminal -> Zoom-Out into Overview and stay open (neutral active ring).
/// 2. Hold `⌥` + tap `S` multiple times from Terminal -> Zoom-Out, step card highlight with blue
///    ring + blue `⌥ S` badge, and release `⌥` to immediately Zoom-In to the highlighted card!
/// 3. Already resting in Overview -> holding `⌥` alone reveals dark `⌥ S` pill on focused card;
///    tapping `S` arms blue ring + blue `⌥ S` pill (release `⌥` enters that card; tapping `S`
///    again while still holding `⌥` cycles to subsequent cards before releasing `⌥`!).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SpaceSwitcherState {
    pub selected: usize,
    pub mod_held: bool,
    pub armed: bool,
    pub entered_from_shortcut: bool,
    pub keyboard_nav: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SwitcherShortcutOutcome {
    /// Opened Overview from a non-Overview page (caller plays Hero Zoom-Out).
    OpenedOverview,
    /// Already in Overview: updated armed/selected highlight state.
    UpdatedOverview,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SwitcherModifierOutcome {
    /// Nothing changed.
    NoChange,
    /// Modifier visual badge toggled; repaint Overview.
    RepaintOnly,
    /// Modifier released while quick-switch was armed -> commit & Zoom-In to `usize`!
    CommitSelection(usize),
}

impl SpaceSwitcherState {
    pub fn reset(&mut self) {
        self.mod_held = false;
        self.armed = false;
        self.entered_from_shortcut = false;
        self.keyboard_nav = false;
    }

    pub fn enter_from_button(&mut self, active_idx: usize, total: usize) {
        self.selected = active_idx.min(total.saturating_sub(1));
        self.mod_held = false;
        self.armed = false;
        self.entered_from_shortcut = false;
        self.keyboard_nav = false;
    }

    pub fn on_shortcut_press(
        &mut self,
        in_overview: bool,
        active_idx: usize,
        total: usize,
        mod_down: bool,
        reverse: bool,
    ) -> SwitcherShortcutOutcome {
        let max_idx = total.saturating_sub(1);
        if !in_overview {
            self.selected = active_idx.min(max_idx);
            self.mod_held = mod_down;
            self.armed = false;
            self.entered_from_shortcut = mod_down;
            self.keyboard_nav = false;
            return SwitcherShortcutOutcome::OpenedOverview;
        }

        if total == 0 {
            return SwitcherShortcutOutcome::UpdatedOverview;
        }

        let delta: isize = if reverse { -1 } else { 1 };
        if !mod_down {
            // Non-modifier custom shortcut: just step highlight cleanly.
            self.step(delta, total);
            self.keyboard_nav = true;
            return SwitcherShortcutOutcome::UpdatedOverview;
        }

        self.mod_held = true;
        if !self.armed && !self.entered_from_shortcut {
            // Resting in Overview -> first `⌥S` arms the currently focused Space
            // (blue ring + blue `⌥ S` badge; releasing `⌥` enters it, another `S` cycles!).
            self.selected = self.selected.min(max_idx);
            self.armed = true;
            self.keyboard_nav = false;
        } else {
            // Continuing the same `⌥` hold from Terminal, or already armed -> cycle selection!
            self.armed = true;
            self.entered_from_shortcut = false;
            self.keyboard_nav = false;
            self.step(delta, total);
        }
        SwitcherShortcutOutcome::UpdatedOverview
    }

    pub fn on_modifier_change(
        &mut self,
        in_overview: bool,
        mod_down: bool,
        total: usize,
    ) -> SwitcherModifierOutcome {
        if !in_overview {
            if self.mod_held || self.armed || self.entered_from_shortcut {
                self.reset();
            }
            return SwitcherModifierOutcome::NoChange;
        }
        if mod_down == self.mod_held {
            return SwitcherModifierOutcome::NoChange;
        }
        self.mod_held = mod_down;
        if !mod_down {
            self.entered_from_shortcut = false;
            if self.armed {
                self.armed = false;
                self.keyboard_nav = false;
                let target = self.selected.min(total.saturating_sub(1));
                return SwitcherModifierOutcome::CommitSelection(target);
            }
        }
        SwitcherModifierOutcome::RepaintOnly
    }

    pub fn step(&mut self, delta: isize, total: usize) {
        if total == 0 {
            return;
        }
        let cur = self.selected.min(total - 1) as isize;
        self.selected = (cur + delta).rem_euclid(total as isize) as usize;
    }

    pub fn on_nav_step(&mut self, delta: isize, total: usize) {
        self.step(delta, total);
        if self.mod_held {
            self.armed = true;
            self.entered_from_shortcut = false;
        } else {
            self.keyboard_nav = true;
        }
    }
}

/// ego-lite inspired Space classification:
/// - `User`: personal human workspaces (e.g. `默认工作区`, `生产运维`, `本地开发`)
/// - `Agent`: isolated AI Agent spaces spawned automatically when Claude / Cursor / MCP connects
///   so AI runs tasks in parallel without stealing your active tabs, while letting you observe,
///   take over manually, or abort at any moment!
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SpaceKind {
    User,
    Agent {
        client_name: String,
        active_task: Option<String>,
        busy: bool,
        completed: bool,
        taken_over: bool,
    },
}

impl SpaceKind {
    pub fn is_agent(&self) -> bool {
        matches!(self, SpaceKind::Agent { .. })
    }

    pub fn is_completed_agent(&self) -> bool {
        matches!(
            self,
            SpaceKind::Agent {
                busy: false,
                completed: true,
                ..
            }
        )
    }

    pub fn is_busy_agent(&self) -> bool {
        matches!(self, SpaceKind::Agent { busy: true, .. })
    }
}

/// An ego-lite style isolated Workspace ("Space") owning a distinct set of tabs,
/// optional bound SSH host group, accent color, and human/AI coordination state.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Space {
    pub id: Uuid,
    pub name: String,
    pub color_hex: String,
    pub kind: SpaceKind,
    /// Optional SSH group bound to this workspace (quick-filter / one-click open group).
    #[serde(default)]
    pub bound_group: Option<String>,
    /// Last active tab ID inside this space so switching spaces restores exact tab focus.
    #[serde(skip)]
    pub last_active_tab: Option<Uuid>,
}

impl Space {
    pub fn new_user(
        name: impl Into<String>,
        color_hex: impl Into<String>,
        bound_group: Option<String>,
    ) -> Self {
        Self {
            id: Uuid::new_v4(),
            name: name.into(),
            color_hex: color_hex.into(),
            kind: SpaceKind::User,
            bound_group,
            last_active_tab: None,
        }
    }

    pub fn new_agent(client_name: impl Into<String>) -> Self {
        let cname = client_name.into();
        let label = if cname.to_lowercase().contains("space") {
            cname.clone()
        } else {
            format!("{cname} 的工作区")
        };
        let color = match cname.to_lowercase().as_str() {
            s if s.contains("claude") => "#d97706",
            s if s.contains("cursor") => "#7c3aed",
            s if s.contains("codex") || s.contains("openai") => "#10b981",
            s if s.contains("antigravity") || s.contains("gemini") => "#268bd2",
            _ => "#6c71c4",
        };
        Self {
            id: Uuid::new_v4(),
            name: label,
            color_hex: color.to_string(),
            kind: SpaceKind::Agent {
                client_name: cname,
                active_task: None,
                busy: false,
                completed: false,
                taken_over: false,
            },
            bound_group: None,
            last_active_tab: None,
        }
    }

    pub fn default_spaces() -> Vec<Self> {
        vec![
            Self::new_user("默认工作区", "#268bd2", None),
            Self::new_user("生产运维", "#dc322f", Some("生产环境".into())),
            Self::new_user("测试集群", "#2aa198", Some("测试环境".into())),
        ]
    }
}

/// Parse `#RRGGBB` hex string into GPUI `u32` RGB integer with a safe fallback.
pub fn parse_hex_rgb(hex: &str, fallback: u32) -> u32 {
    let cleaned = hex.trim().trim_start_matches('#');
    u32::from_str_radix(cleaned, 16).unwrap_or(fallback)
}

/// Serializable window geometry restored across launches.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedWindowBounds {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    #[serde(default)]
    pub maximized: bool,
}

impl SavedWindowBounds {
    pub fn from_gpui(wb: WindowBounds) -> Self {
        let (bounds, maximized) = match wb {
            WindowBounds::Windowed(b) => (b, false),
            WindowBounds::Maximized(b) => (b, true),
            WindowBounds::Fullscreen(b) => (b, true),
        };
        Self {
            x: f32::from(bounds.origin.x),
            y: f32::from(bounds.origin.y),
            width: f32::from(bounds.size.width).clamp(860.0, 6000.0),
            height: f32::from(bounds.size.height).clamp(560.0, 4000.0),
            maximized,
        }
    }

    pub fn to_gpui(self) -> WindowBounds {
        let w = self.width.clamp(860.0, 6000.0);
        let h = self.height.clamp(560.0, 4000.0);
        let x = self.x.clamp(-2000.0, 6000.0);
        let y = self.y.clamp(0.0, 4000.0);
        let bounds: Bounds<Pixels> = Bounds::new(point(px(x), px(y)), size(px(w), px(h)));
        if self.maximized {
            WindowBounds::Maximized(bounds)
        } else {
            WindowBounds::Windowed(bounds)
        }
    }
}

/// Persistent user workspaces + window layout stored at `~/.config/my-terminal/spaces.json`.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct SpaceStore {
    pub spaces: Vec<Space>,
    pub active_space_id: Option<Uuid>,
    pub window_bounds: Option<SavedWindowBounds>,
    pub show_ssh_sidebar: bool,
}

impl Default for SpaceStore {
    fn default() -> Self {
        Self {
            spaces: Space::default_spaces(),
            active_space_id: None,
            window_bounds: None,
            show_ssh_sidebar: false,
        }
    }
}

impl SpaceStore {
    pub fn config_path() -> PathBuf {
        dirs::home_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join(".config")
            .join("my-terminal")
            .join("spaces.json")
    }

    pub fn load_default() -> Self {
        Self::load_from(&Self::config_path())
    }

    pub fn load_from(path: &Path) -> Self {
        let mut parsed: Self =
            term_core::load_config(path, "工作区", |raw| serde_json::from_str(raw).ok())
                .unwrap_or_default();
        // Never restore transient AI Agent spaces from disk; ensure at least one user space exists.
        parsed.spaces.retain(|s| !s.kind.is_agent());
        if parsed.spaces.is_empty() {
            parsed.spaces = Space::default_spaces();
        }
        parsed
    }

    pub fn save(&self) {
        let mut clean = self.clone();
        clean.spaces.retain(|s| !s.kind.is_agent());
        if clean.spaces.is_empty() {
            clean.spaces = Space::default_spaces();
        }
        if let Ok(json) = serde_json::to_string_pretty(&clean) {
            term_core::save_config_async(Self::config_path(), json, false);
        }
    }

    #[cfg(test)]
    pub fn save_to(&self, path: &Path) -> std::io::Result<()> {
        let mut clean = self.clone();
        clean.spaces.retain(|s| !s.kind.is_agent());
        if clean.spaces.is_empty() {
            clean.spaces = Space::default_spaces();
        }
        let json = serde_json::to_string_pretty(&clean).map_err(std::io::Error::other)?;
        term_core::save_config(path, &json, false)
    }

    pub fn active_space_index(&self) -> usize {
        self.active_space_id
            .and_then(|id| self.spaces.iter().position(|s| s.id == id))
            .unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn space_store_persists_user_spaces_and_filters_agent_spaces() {
        let dir = std::env::temp_dir().join(format!("my_term_spaces_{}", Uuid::new_v4()));
        let path = dir.join("spaces.json");

        let mut s1 = Space::new_user("核心生产", "#dc322f", Some("生产环境".into()));
        s1.last_active_tab = Some(Uuid::new_v4());
        let s2 = Space::new_user("研发调试", "#268bd2", None);
        let agent = Space::new_agent("Claude");

        let store = SpaceStore {
            spaces: vec![s1.clone(), s2.clone(), agent],
            active_space_id: Some(s2.id),
            window_bounds: Some(SavedWindowBounds {
                x: 120.0,
                y: 80.0,
                width: 1440.0,
                height: 900.0,
                maximized: false,
            }),
            show_ssh_sidebar: true,
        };
        store.save_to(&path).expect("save spaces.json");

        let loaded = SpaceStore::load_from(&path);
        assert_eq!(loaded.spaces.len(), 2);
        assert_eq!(loaded.spaces[0].name, "核心生产");
        assert_eq!(loaded.spaces[0].bound_group.as_deref(), Some("生产环境"));
        assert!(loaded.spaces[0].last_active_tab.is_none());
        assert_eq!(loaded.active_space_index(), 1);
        assert!(loaded.show_ssh_sidebar);
        assert_eq!(loaded.window_bounds.map(|b| b.width), Some(1440.0));

        // A damaged file does not cost the spaces that were set up.
        std::fs::write(&path, "{ invalid json").unwrap();
        let restored = SpaceStore::load_from(&path);
        assert_eq!(restored.spaces.len(), 2);
        assert_eq!(restored.spaces[0].name, "核心生产");

        // With nothing to go back to, there are the default ones.
        let elsewhere = dir.join("elsewhere.json");
        std::fs::write(&elsewhere, "{ invalid json").unwrap();
        assert_eq!(SpaceStore::load_from(&elsewhere).spaces.len(), 3);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn switcher_clip1_quick_tap_stays_then_hold_arm_and_release_enters() {
        let mut sw = SpaceSwitcherState::default();
        // Quick tap `⌥S` from Space 0 -> opens Overview
        assert_eq!(
            sw.on_shortcut_press(false, 0, 3, true, false),
            SwitcherShortcutOutcome::OpenedOverview
        );
        assert_eq!(sw.selected, 0);
        assert!(sw.mod_held);
        assert!(!sw.armed);

        // Immediately release `⌥` without tapping `S` again -> stays in Overview (no commit!)
        assert_eq!(
            sw.on_modifier_change(true, false, 3),
            SwitcherModifierOutcome::RepaintOnly
        );
        assert!(!sw.mod_held);
        assert!(!sw.armed);

        // Resting in Overview: press & hold `⌥` alone -> reveals dark `⌥ S` badge
        assert_eq!(
            sw.on_modifier_change(true, true, 3),
            SwitcherModifierOutcome::RepaintOnly
        );
        assert!(sw.mod_held);
        assert!(!sw.armed);

        // Tap `S` while holding `⌥` -> arms Card 0 (blue ring + blue `⌥ S` badge)
        assert_eq!(
            sw.on_shortcut_press(true, 0, 3, true, false),
            SwitcherShortcutOutcome::UpdatedOverview
        );
        assert_eq!(sw.selected, 0);
        assert!(sw.armed);

        // Release `⌥` -> immediately commits Card 0!
        assert_eq!(
            sw.on_modifier_change(true, false, 3),
            SwitcherModifierOutcome::CommitSelection(0)
        );
        assert!(!sw.armed);
        assert!(!sw.mod_held);
    }

    #[test]
    fn switcher_clip2_and_clip3_hold_option_cycle_multiple_times_and_release() {
        let mut sw = SpaceSwitcherState::default();
        // Clip 2: From Space 0, hold `⌥` + tap `S` (1st) -> opens Overview on 0
        assert_eq!(
            sw.on_shortcut_press(false, 0, 3, true, false),
            SwitcherShortcutOutcome::OpenedOverview
        );
        assert_eq!(sw.selected, 0);

        // Keep holding `⌥` + tap `S` (2nd) -> arms & moves to Space 1
        sw.on_shortcut_press(true, 0, 3, true, false);
        assert_eq!(sw.selected, 1);
        assert!(sw.armed);

        // Keep holding `⌥` + tap `S` (3rd) -> moves to Space 2
        sw.on_shortcut_press(true, 0, 3, true, false);
        assert_eq!(sw.selected, 2);
        assert!(sw.armed);

        // Release `⌥` -> commits Space 2!
        assert_eq!(
            sw.on_modifier_change(true, false, 3),
            SwitcherModifierOutcome::CommitSelection(2)
        );

        // Clip 3: From Space 2, hold `⌥` + tap `S` (1st) -> opens Overview on Space 2
        assert_eq!(
            sw.on_shortcut_press(false, 2, 3, true, false),
            SwitcherShortcutOutcome::OpenedOverview
        );
        assert_eq!(sw.selected, 2);

        // Tap `S` -> wraps cleanly to Space 0, tap `S` -> Space 1
        sw.on_shortcut_press(true, 2, 3, true, false);
        assert_eq!(sw.selected, 0);
        sw.on_shortcut_press(true, 2, 3, true, false);
        assert_eq!(sw.selected, 1);

        // Reverse tap `⌥⇧S` -> back to Space 0, then forward -> Space 1
        sw.on_shortcut_press(true, 2, 3, true, true);
        assert_eq!(sw.selected, 0);
        sw.on_shortcut_press(true, 2, 3, true, false);
        assert_eq!(sw.selected, 1);

        // Release `⌥` -> commits Space 1!
        assert_eq!(
            sw.on_modifier_change(true, false, 3),
            SwitcherModifierOutcome::CommitSelection(1)
        );
    }

    #[test]
    fn overview_grid_layout_and_hero_rect_interpolation_are_exact() {
        let wide = OverviewGridLayout::compute(1908.0, 976.0);
        assert_eq!(wide.cols, 4);
        let c0 = wide.card_rect(0, 0.0);
        let c1 = wide.card_rect(1, 0.0);
        let c4 = wide.card_rect(4, -50.0);
        assert_eq!(c0.x, wide.pad_x);
        assert_eq!(c0.y, wide.header_h + wide.pad_top);
        assert!((c1.x - (c0.x + wide.card_w + wide.gap_x)).abs() < 0.01);
        assert_eq!(c1.y, c0.y);
        assert!(c4.y > c0.y);

        let full = HeroRect::full_window(1908.0, 976.0);
        assert_eq!(HeroRect::lerp(c1, full, 0.0), c1);
        assert_eq!(HeroRect::lerp(c1, full, 1.0), full);
        let mid = HeroRect::lerp(c1, full, 0.5);
        assert!((mid.w - (c1.w + full.w) * 0.5).abs() < 0.01);

        let medium = OverviewGridLayout::compute(1200.0, 800.0);
        assert_eq!(medium.cols, 3);
        let compact = OverviewGridLayout::compute(760.0, 640.0);
        assert_eq!(compact.cols, 2);
        // However wide the window is, a full row leaves nothing over at its end.
        for win_w in [
            760.0, 1200.0, 1360.0, 1704.0, 1908.0, 2560.0, 3440.0, 5120.0,
        ] {
            let grid = OverviewGridLayout::compute(win_w, win_w / 1.8);
            let last = grid.card_rect(grid.cols - 1, 0.0);
            let left_over = win_w - grid.pad_x - (last.x + last.w);
            assert!(
                (0.0..grid.cols as f32).contains(&left_over),
                "{win_w}: {left_over}"
            );
        }
    }

    /// Send a space somewhere at a given millisecond.
    type Order = (u64, fn(&mut SpaceZooms, Uuid, Instant), Uuid);

    /// How open `space` is after each millisecond of 0..=600.
    fn watch(space: Uuid, orders: &[Order]) -> Vec<f32> {
        let start = Instant::now();
        let mut zooms = SpaceZooms::default();
        let mut last = 0.0;
        (0..=600)
            .map(|ms| {
                let now = start + Duration::from_millis(ms);
                for (_, order, target) in orders.iter().filter(|(at, ..)| *at == ms) {
                    order(&mut zooms, *target, now);
                }
                zooms.advance(now);
                if let Some((_, at)) = zooms.frames(now).into_iter().find(|(id, _)| *id == space) {
                    last = at;
                } else {
                    last = f32::round(last);
                }
                last
            })
            .collect()
    }

    /// The largest step from one millisecond to the next.
    fn largest_step(path: &[f32]) -> f32 {
        path.windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0, f32::max)
    }

    #[test]
    fn a_zoom_starts_and_stops_softly() {
        let a = Uuid::new_v4();
        let out = watch(a, &[(0, SpaceZooms::shrink, a)]);
        assert_eq!((out[0], out[600]), (1.0, 0.0));
        assert!(out.windows(2).all(|w| w[1] <= w[0]), "never turns back");
        assert!(
            out[8] > 0.98,
            "one frame in, it has hardly moved: {}",
            out[8]
        );
        assert!(out[200] < 0.1, "most of the way within 0.2 s: {}", out[200]);
        assert!(out[420] < 0.002, "there within 0.4 s: {}", out[420]);
        assert!(largest_step(&out) < 0.01, "no jump: {}", largest_step(&out));

        let into = watch(a, &[(0, SpaceZooms::grow, a)]);
        assert_eq!((into[0], into[600]), (0.0, 1.0));
        assert!(largest_step(&into) < 0.01);
    }

    #[test]
    fn turning_back_halfway_keeps_the_momentum() {
        let a = Uuid::new_v4();
        let path = watch(a, &[(0, SpaceZooms::shrink, a), (70, SpaceZooms::grow, a)]);
        assert!(largest_step(&path) < 0.01);
        // It goes on in the old direction for a moment before it comes back.
        assert!(path[75] < path[70]);
        assert_eq!(path[600], 1.0);
        let speeds: Vec<f32> = path.windows(2).map(|w| w[1] - w[0]).collect();
        assert!(
            largest_step(&speeds[..500]) < 0.0012,
            "{}",
            largest_step(&speeds[..500])
        );
    }

    #[test]
    fn choosing_another_space_on_the_way_moves_both() {
        let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
        let orders: [Order; 2] = [(0, SpaceZooms::shrink, a), (90, SpaceZooms::grow, b)];
        let (first, second) = (watch(a, &orders), watch(b, &orders));
        assert!(
            first[90] > 0.4,
            "still on its way when the other one is chosen"
        );
        assert_eq!((first[600], second[600]), (0.0, 1.0));
        assert!(largest_step(&first) < 0.01 && largest_step(&second) < 0.01);

        // The chosen one is on top, and once it fills the window nothing is left to draw.
        let now = Instant::now();
        let mut zooms = SpaceZooms::default();
        zooms.shrink(a, now);
        zooms.grow(b, now + Duration::from_millis(90));
        let later = now + Duration::from_millis(150);
        let order: Vec<Uuid> = zooms.frames(later).iter().map(|(id, _)| *id).collect();
        assert_eq!(order, [a, b]);
        zooms.advance(now + Duration::from_millis(900));
        assert!(zooms.frames(now).is_empty());
    }
}
