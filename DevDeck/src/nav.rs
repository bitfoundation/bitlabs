//! Workbench basics that aren't one view's: Go Back / Go Forward through the places the
//! editor showed (Alt+Left / Alt+Right, the mouse's back and forward buttons), zoom
//! (Ctrl+= / Ctrl+- / Ctrl+0, Ctrl+wheel), the editor's overtype mode (Insert), and moving
//! the keyboard around the window (Tab / Shift+Tab, F6 / Shift+F6), like VS Code.

use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetFocus, SetFocus};
use windows_sys::Win32::UI::WindowsAndMessaging::IsWindowVisible;

use crate::app::*;
use crate::editor::Pos;

/// Places Go Back remembers.
const NAV_MAX: usize = 50;
/// A caret move of more lines than this, within a file, leaves a place (like VS Code's).
const NAV_LINES: usize = 10;
/// Zoom levels, as VS Code's `window.zoomLevel`: each level is 20% larger.
pub const ZOOM_MIN: i32 = -5;
pub const ZOOM_MAX: i32 = 8;

/// The scale factor of zoom level `level`.
pub fn zoom_factor(level: i32) -> f32 {
    1.2f32.powi(level.clamp(ZOOM_MIN, ZOOM_MAX))
}

/// A place Tab / Shift+Tab visit.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Stop {
    /// The commit message box.
    Commit,
    /// A box of the Search view (search, replace, include, exclude).
    Box(usize),
    /// A list of the side bar, or the editor area (`Focus::Main`).
    View(Focus),
}

/// A place in the editor area: a tab (by its key) and, in a file, the caret.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    pub key: String,
    pub cur: Option<Pos>,
}

#[derive(Default)]
pub struct Nav {
    /// Most recent last.
    back: Vec<Place>,
    fwd: Vec<Place>,
    /// Where the editor is, as last seen.
    here: Option<Place>,
    /// A place gone to whose file is still loading: (its view gen, the caret).
    pending: Option<(u64, Pos)>,
    /// Ctrl+wheel delta not yet a zoom step (high-resolution wheels send less than a notch).
    wheel: i32,
}

impl Nav {
    /// Notes where the editor is now. Leaving a place (another tab, no tab, or a caret jump
    /// of more than `NAV_LINES` lines) remembers it for Go Back and forgets the places to go
    /// forward to.
    pub fn note(&mut self, now: Option<Place>) {
        if now == self.here {
            return;
        }
        if let Some(old) = self.here.take() {
            let left = match &now {
                None => true,
                Some(n) if n.key != old.key => true,
                Some(n) => matches!((n.cur, old.cur), (Some(a), Some(b)) if a.0.abs_diff(b.0) > NAV_LINES),
            };
            if left {
                if self.back.last() != Some(&old) {
                    self.back.push(old);
                    if self.back.len() > NAV_MAX {
                        self.back.remove(0);
                    }
                }
                self.fwd.clear();
            }
        }
        self.here = now;
    }

    pub fn can_go(&self, back: bool) -> bool {
        !if back { &self.back } else { &self.fwd }.is_empty()
    }
}

impl App {
    /// The active tab, and the caret when it is a file.
    fn nav_place(&self) -> Option<Place> {
        let t = self.tabs.get(self.tab_active)?;
        let cur = match &self.view {
            MainView::File(f) if f.ed.editable => Some(f.ed.cur),
            _ => None,
        };
        Some(Place { key: t.key.clone(), cur })
    }

    /// Follows the editor: called after each message the window handled.
    pub fn nav_track(&mut self) {
        if self.in_other_group() {
            return;
        }
        let now = self.nav_place();
        self.nav.note(now);
    }

    /// Go Back (Alt+Left, the mouse's back button) / Go Forward (Alt+Right, the forward
    /// button). Places whose tab can't be opened again (a closed terminal or commit, a file
    /// that is gone) are skipped.
    pub fn navigate(&mut self, back: bool) {
        self.nav_track();
        loop {
            let next = if back { self.nav.back.pop() } else { self.nav.fwd.pop() };
            let Some(p) = next else { return };
            if Some(&p) == self.nav.here.as_ref() || !self.nav_open(&p) {
                continue;
            }
            if let Some(h) = self.nav.here.take() {
                if back {
                    self.nav.fwd.push(h);
                } else {
                    self.nav.back.push(h);
                }
            }
            self.nav.here = self.nav_place();
            return;
        }
    }

    fn nav_open(&mut self, p: &Place) -> bool {
        if let Some((g, i)) = self.find_tab(&p.key) {
            self.set_active_group(g);
            self.activate_tab(i);
        } else if !self.open_key(&p.key, false) {
            return false;
        }
        self.nav.pending = None;
        if let Some(c) = p.cur {
            if matches!(self.view, MainView::Loading(_)) {
                let gen = self.tabs.get(self.tab_active).map(|t| t.gen).unwrap_or(0);
                self.nav.pending = Some((gen, c));
            } else {
                self.goto_line(c.0 + 1, Some(c.1 + 1));
            }
        }
        self.focus = Focus::Main;
        self.sync_term_focus();
        self.invalidate();
        true
    }

    /// A view finished loading into the tab with `gen`: a place gone back to gets its caret.
    pub fn nav_loaded(&mut self, gen: u64) {
        match self.nav.pending {
            Some((g, c)) if g == gen => {
                self.nav.pending = None;
                self.goto_line(c.0 + 1, Some(c.1 + 1));
                self.nav.here = self.nav_place();
            }
            _ => {}
        }
    }

    /// Zoom level `level` for the whole window (VS Code's View: Zoom In / Out / Reset Zoom),
    /// remembered in the settings. Scroll positions follow, so the views keep showing the
    /// same content.
    pub fn set_zoom(&mut self, level: i32) {
        let level = level.clamp(ZOOM_MIN, ZOOM_MAX);
        if level == self.st.zoom {
            return;
        }
        let old = self.scale;
        self.st.zoom = level;
        self.st.save();
        crate::apply_dpi(self, self.dpi);
        let k = self.scale / old;
        let z = move |v: i32| (v as f32 * k).round() as i32;
        for (i, s) in self.scroll.iter_mut().enumerate() {
            if i != Area::Main as usize {
                *s = z(*s);
            }
        }
        self.layout();
        self.each_group(|a| {
            a.scroll[Area::Main as usize] = z(a.scroll[Area::Main as usize]);
            a.hscroll = z(a.hscroll);
            for t in a.tabs.iter_mut() {
                t.scroll = z(t.scroll);
                t.hscroll = z(t.hscroll);
            }
            a.clamp_scroll(Area::Main);
        });
        for a in [Area::Changes, Area::Graph, Area::Output, Area::Pick, Area::Branches, Area::Explorer, Area::Search] {
            self.clamp_scroll(a);
        }
        self.invalidate();
    }

    /// The places Tab visits, in order: the side bar's boxes and lists (as shown), then the
    /// editor area.
    fn focus_stops(&self) -> Vec<Stop> {
        let mut v = Vec::new();
        if self.st.sidebar_visible {
            match self.st.side_view {
                1 => v.push(Stop::View(Focus::Explorer)),
                2 => {
                    let shown = [true, self.srch.show_replace, self.srch.show_details, self.srch.show_details];
                    v.extend((0..4).filter(|&k| shown[k]).map(Stop::Box));
                    v.push(Stop::View(Focus::Search));
                }
                _ => {
                    if unsafe { IsWindowVisible(self.commit_edit) } != 0 {
                        v.push(Stop::Commit);
                    }
                    v.push(Stop::View(Focus::Changes));
                    if self.st.graph_open {
                        v.push(Stop::View(Focus::Graph));
                    }
                    if self.st.branches_open {
                        v.push(Stop::View(Focus::Branches));
                    }
                }
            }
        }
        v.push(Stop::View(Focus::Main));
        v
    }

    /// Where the keyboard is, as a Tab stop; None in a box Tab doesn't visit (the find
    /// widget's, the quick pick's).
    fn focus_stop(&self) -> Option<Stop> {
        let f = unsafe { GetFocus() };
        if f == self.commit_edit {
            return Some(Stop::Commit);
        }
        if let Some(k) = (0..4).find(|&k| self.srch.edit(k) == f) {
            return Some(Stop::Box(k));
        }
        if f != self.hwnd {
            return None;
        }
        Some(Stop::View(match self.focus {
            // a terminal tab is the editor area
            Focus::Terminal if self.term_editor_focus => Focus::Main,
            f => f,
        }))
    }

    fn set_stop(&mut self, s: Stop) {
        match s {
            Stop::Commit => unsafe {
                SetFocus(self.commit_edit);
            },
            Stop::Box(k) => self.search_focus_edit(k),
            Stop::View(Focus::Search) => self.search_focus_results(),
            Stop::View(f) => {
                unsafe {
                    if GetFocus() != self.hwnd {
                        SetFocus(self.hwnd);
                    }
                }
                self.focus = f;
                // a terminal tab in the editor area takes the keys when the editor gets focus
                self.sync_term_focus();
            }
        }
        self.invalidate();
    }

    /// Tab / Shift+Tab outside the editor: the next / previous of `focus_stops`, wrapping
    /// around (the commit box and the Search view's boxes are stops too).
    pub fn focus_cycle(&mut self, back: bool) {
        let order = self.focus_stops();
        let n = order.len();
        let at = self.focus_stop().and_then(|s| order.iter().position(|o| *o == s));
        let next = match at {
            Some(p) => order[(p + if back { n - 1 } else { 1 }) % n],
            None => order[0],
        };
        self.set_stop(next);
    }

    /// F6 / Shift+F6 (VS Code's Focus Next / Previous Part): the side bar, the editor area
    /// and the panel's terminal, as shown.
    pub fn focus_part(&mut self, back: bool) {
        let panel = self.terminal_visible() && self.panel_term().is_some();
        let parts: Vec<u8> = [self.st.sidebar_visible.then_some(0), Some(1), panel.then_some(2)].into_iter().flatten().collect();
        let cur = if self.focus == Focus::Terminal && !self.term_editor_focus {
            2
        } else {
            match self.focus_stop() {
                None | Some(Stop::View(Focus::Main)) => 1,
                Some(_) => 0,
            }
        };
        let n = parts.len();
        let p = parts.iter().position(|&x| x == cur).unwrap_or(0);
        match parts[(p + if back { n - 1 } else { 1 }) % n] {
            0 => {
                let first = self.focus_stops()[0];
                self.set_stop(first);
            }
            1 => self.set_stop(Stop::View(Focus::Main)),
            _ => {
                self.focus = Focus::Terminal;
                self.term_editor_focus = false;
                unsafe {
                    SetFocus(self.hwnd);
                }
                self.invalidate();
            }
        }
    }

    /// Ctrl+wheel: a zoom level a notch, up zooms in.
    pub fn zoom_wheel(&mut self, delta: i32) {
        // a turn the other way starts over
        if self.nav.wheel.signum() * delta.signum() < 0 {
            self.nav.wheel = 0;
        }
        self.nav.wheel += delta;
        let steps = self.nav.wheel / 120;
        if steps != 0 {
            self.nav.wheel -= steps * 120;
            self.set_zoom(self.st.zoom + steps);
        }
    }

    /// The commands of this module; false for the others.
    pub fn nav_exec(&mut self, c: Cmd) -> bool {
        match c {
            Cmd::NavigateBack => self.navigate(true),
            Cmd::NavigateForward => self.navigate(false),
            Cmd::ZoomIn => self.set_zoom(self.st.zoom + 1),
            Cmd::ZoomOut => self.set_zoom(self.st.zoom - 1),
            Cmd::ZoomReset => self.set_zoom(0),
            Cmd::FocusNextPart => self.focus_part(false),
            Cmd::FocusPrevPart => self.focus_part(true),
            Cmd::ToggleOvertype => {
                self.overtype = !self.overtype;
                self.invalidate();
            }
            _ => return false,
        }
        true
    }
}

/// The zoom keys, which work everywhere, also in the terminal: Ctrl+= / Ctrl+- (with or
/// without Shift, and on the number pad), Ctrl+0 / Ctrl+NumPad0.
pub fn zoom_key(vk: u16, ctrl: bool, alt: bool) -> Option<Cmd> {
    if !ctrl || alt {
        return None;
    }
    match vk {
        0xBB | 0x6B => Some(Cmd::ZoomIn),
        0xBD | 0x6D => Some(Cmd::ZoomOut),
        0x30 | 0x60 => Some(Cmd::ZoomReset),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(key: &str, line: usize) -> Option<Place> {
        Some(Place { key: key.into(), cur: Some((line, 0)) })
    }

    #[test]
    fn places_are_left_by_tab_switches_and_long_jumps() {
        let mut n = Nav::default();
        n.note(at("file:a", 0));
        // small moves follow the caret
        n.note(at("file:a", 5));
        n.note(at("file:a", 12));
        assert!(n.back.is_empty());
        // a jump of more than 10 lines leaves the place
        n.note(at("file:a", 40));
        assert_eq!(n.back, vec![at("file:a", 12).unwrap()]);
        // another tab
        n.note(at("file:b", 3));
        assert_eq!(n.back.len(), 2);
        // a file still loading (no caret) is the same place
        n.note(Some(Place { key: "file:b".into(), cur: None }));
        n.note(at("file:b", 90));
        assert_eq!(n.back.len(), 2);
        // closing the last tab leaves it too, and a new place forgets the way forward
        n.fwd.push(at("file:z", 0).unwrap());
        n.note(None);
        assert_eq!(n.back.last(), at("file:b", 90).as_ref());
        assert!(n.fwd.is_empty());
    }

    #[test]
    fn zoom_levels_scale_by_a_fifth() {
        assert_eq!(zoom_factor(0), 1.0);
        assert!((zoom_factor(1) - 1.2).abs() < 1e-6);
        assert!((zoom_factor(-1) - 1.0 / 1.2).abs() < 1e-6);
        assert_eq!(zoom_factor(100), zoom_factor(ZOOM_MAX));
    }
}
