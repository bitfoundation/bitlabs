//! Editor groups, like VS Code's: the editor area split into columns side by side, each with
//! its own tabs (in the title bar above it), active tab, scroll position and view. One group
//! is active: it has the keyboard, and opened files, diffs and terminals go into it.
//!
//! The rest of the app works on "the" editor (`App::tabs`, `App::view`, the main scroll
//! position, `l.main_body`...). Those fields hold the state of one group, `Groups::cur`
//! (normally the active one); the other groups keep theirs in `Groups::list`. `with_group`
//! swaps a group's state in for a moment, so painting, mouse input and background results
//! for another group run the same code as the active one.
//!
//! A tab is in one group at a time (its key is unique across the groups): opening something
//! that is open in another group activates it there, and splitting moves the tab into the new
//! group. Closing the last tab of a group removes the group.

use std::cell::Cell;

use windows_sys::Win32::Foundation::RECT;

use crate::app::*;
use crate::quickdiff::QuickDiff;
use crate::tabs::EditorTab;
use crate::win::{contains, rect, rh, rw, Gfx};
use crate::wrap::WrapMap;

/// A group's share of the editor area's width when it is created or sizes are reset.
const SIZE: f32 = 1.0;

/// A group's editor state. For the group in `App` (`Groups::cur`) it is a placeholder; the
/// fields are swapped with `App`'s by `App::swap_slot`.
pub struct EditorGroup {
    /// Never changes (indices do, as groups come and go).
    pub id: u64,
    pub tabs: Vec<EditorTab>,
    pub tab_active: usize,
    pub tab_scroll: TabScroll,
    pub view: MainView,
    pub scroll: i32,
    pub hscroll: i32,
    pub wrap: Option<WrapMap>,
    pub qd: QuickDiff,
    pub file_cols: Cell<(u64, u64, usize)>,
    /// `l.main`, `l.main_header`, `l.main_body` of the group.
    pub main: RECT,
    pub header: RECT,
    pub body: RECT,
    /// Share of the editor area's width (relative to the other groups'). Not swapped.
    pub size: f32,
}

impl EditorGroup {
    fn new(id: u64, size: f32) -> EditorGroup {
        let z = rect(0, 0, 0, 0);
        EditorGroup { id, tabs: Vec::new(), tab_active: 0, tab_scroll: TabScroll::default(), view: MainView::Empty, scroll: 0, hscroll: 0, wrap: None, qd: QuickDiff::default(), file_cols: Cell::new((0, 0, 0)), main: z, header: z, body: z, size }
    }
}

pub struct Groups {
    pub list: Vec<EditorGroup>,
    /// The group with the keyboard, where things open.
    pub active: usize,
    /// The group whose state is in `App` (the active one, except inside `with_group`).
    pub cur: usize,
    /// The group under the mouse: only it shows hover effects.
    pub hover: usize,
    next_id: u64,
    /// Inside `each_group`: emptied groups are removed after it.
    batch: bool,
    /// Groups whose last tab was closed or moved away (by id), removed by `prune_empty_groups`.
    emptied: Vec<u64>,
}

impl Default for Groups {
    fn default() -> Groups {
        Groups { list: vec![EditorGroup::new(0, SIZE)], active: 0, cur: 0, hover: 0, next_id: 1, batch: false, emptied: Vec::new() }
    }
}

/// Where a dragged tab goes when it is dropped.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TabDrop {
    /// Into group `.0`, at tab index `.1` (None: after its active tab).
    Into(usize, Option<usize>),
    /// Into a new group left (`.1` false) or right of group `.0`.
    Split(usize, bool),
}

impl App {
    // ------------------------------------------------------------ swapping

    /// Exchanges `App`'s editor fields with slot `k`.
    fn swap_slot(&mut self, k: usize) {
        let g = &mut self.grp.list[k];
        std::mem::swap(&mut self.tabs, &mut g.tabs);
        std::mem::swap(&mut self.tab_active, &mut g.tab_active);
        std::mem::swap(&mut self.tab_scroll, &mut g.tab_scroll);
        std::mem::swap(&mut self.view, &mut g.view);
        std::mem::swap(&mut self.scroll[Area::Main as usize], &mut g.scroll);
        std::mem::swap(&mut self.hscroll, &mut g.hscroll);
        std::mem::swap(&mut self.wrap, &mut g.wrap);
        std::mem::swap(&mut self.qd, &mut g.qd);
        std::mem::swap(&mut self.file_cols, &mut g.file_cols);
        std::mem::swap(&mut self.l.main, &mut g.main);
        std::mem::swap(&mut self.l.main_header, &mut g.header);
        std::mem::swap(&mut self.l.main_body, &mut g.body);
    }

    /// Puts group `k`'s state into `App` (and the current one's back into its slot).
    fn load_group(&mut self, k: usize) {
        let c = self.grp.cur;
        if k == c || k >= self.grp.list.len() {
            return;
        }
        self.swap_slot(c);
        self.swap_slot(k);
        self.grp.cur = k;
    }

    /// Runs `f` with group `k`'s state in `App`, then puts things back.
    pub fn with_group<R>(&mut self, k: usize, f: impl FnOnce(&mut App) -> R) -> R {
        let prev = self.grp.cur;
        if k == prev || k >= self.grp.list.len() {
            return f(self);
        }
        self.load_group(k);
        let r = f(self);
        self.load_group(prev);
        r
    }

    /// Runs `f` for every group (with its state in `App`). Groups emptied by it are removed
    /// afterwards.
    pub fn each_group(&mut self, mut f: impl FnMut(&mut App)) {
        let batch = std::mem::replace(&mut self.grp.batch, true);
        for k in 0..self.grp.list.len() {
            self.with_group(k, &mut f);
        }
        self.grp.batch = batch;
        self.prune_empty_groups();
    }

    /// True while `App` holds another group than the active one (painting it, routing a
    /// result or a mouse event to it): things that follow the active editor (the Explorer's
    /// selection, the keyboard focus, Quick Open's history) are left alone.
    pub fn in_other_group(&self) -> bool {
        self.grp.cur != self.grp.active
    }

    // ------------------------------------------------------------ reading

    pub fn group_count(&self) -> usize {
        self.grp.list.len()
    }

    /// (tabs, active tab, shown view) of group `k`.
    fn group_parts(&self, k: usize) -> (&[EditorTab], usize, &MainView) {
        if k == self.grp.cur {
            (&self.tabs, self.tab_active, &self.view)
        } else {
            let g = &self.grp.list[k];
            (&g.tabs, g.tab_active, &g.view)
        }
    }

    pub fn group_tabs(&self, k: usize) -> &[EditorTab] {
        self.group_parts(k).0
    }

    /// The view group `k` shows.
    pub fn group_shown(&self, k: usize) -> &MainView {
        self.group_parts(k).2
    }

    /// The view of tab `i` of group `k`.
    pub fn group_view(&self, k: usize, i: usize) -> &MainView {
        let (tabs, active, view) = self.group_parts(k);
        if i == active {
            view
        } else {
            &tabs[i].view
        }
    }

    pub fn group_view_mut(&mut self, k: usize, i: usize) -> &mut MainView {
        if k == self.grp.cur {
            if i == self.tab_active {
                &mut self.view
            } else {
                &mut self.tabs[i].view
            }
        } else {
            let g = &mut self.grp.list[k];
            if i == g.tab_active {
                &mut g.view
            } else {
                &mut g.tabs[i].view
            }
        }
    }

    pub fn group_tab_mut(&mut self, k: usize, i: usize) -> Option<&mut EditorTab> {
        if k == self.grp.cur {
            self.tabs.get_mut(i)
        } else {
            self.grp.list.get_mut(k)?.tabs.get_mut(i)
        }
    }

    /// (main, header, body) of group `k`.
    pub fn group_rects(&self, k: usize) -> (RECT, RECT, RECT) {
        if k == self.grp.cur {
            (self.l.main, self.l.main_header, self.l.main_body)
        } else {
            let g = &self.grp.list[k];
            (g.main, g.header, g.body)
        }
    }

    /// Every tab, as (group, index).
    pub fn all_tabs(&self) -> Vec<(usize, usize)> {
        (0..self.group_count()).flat_map(|k| (0..self.group_tabs(k).len()).map(move |i| (k, i))).collect()
    }

    /// The tab that matches `f`, as (group, index), the current group first.
    pub fn find_tab_by(&self, f: impl Fn(&EditorTab) -> bool) -> Option<(usize, usize)> {
        let cur = self.grp.cur;
        if let Some(i) = self.tabs.iter().position(&f) {
            return Some((cur, i));
        }
        (0..self.group_count()).filter(|&k| k != cur).find_map(|k| self.group_tabs(k).iter().position(&f).map(|i| (k, i)))
    }

    /// The tab with `key`, as (group, index).
    pub fn find_tab(&self, key: &str) -> Option<(usize, usize)> {
        self.find_tab_by(|t| t.key == key)
    }

    /// The file views of every tab (to search their unsaved text).
    pub fn all_file_views(&self) -> Vec<&FileView> {
        self.all_tabs()
            .into_iter()
            .filter_map(|(k, i)| match self.group_view(k, i) {
                MainView::File(f) => Some(f),
                _ => None,
            })
            .collect()
    }

    pub fn group_tab_dirty(&self, k: usize, i: usize) -> bool {
        matches!(self.group_view(k, i), MainView::File(f) if f.ed.dirty())
    }

    /// The group at client point `x`, `y` (its tab strip or its area).
    pub fn group_at(&self, x: i32, y: i32) -> Option<usize> {
        (0..self.group_count()).find(|&k| {
            let (main, header, _) = self.group_rects(k);
            contains(&main, x, y) || contains(&header, x, y)
        })
    }

    /// The group mouse input at `x`, `y` goes to: the one under it, but the active one during
    /// a drag or while an overlay is open.
    fn mouse_group(&self, x: i32, y: i32) -> usize {
        if self.drag.is_some() || self.overlay.is_some() {
            return self.grp.active;
        }
        self.group_at(x, y).unwrap_or(self.grp.active)
    }

    // ------------------------------------------------------------ mouse routing

    pub fn route_mouse_move(&mut self, x: i32, y: i32) {
        let k = self.mouse_group(x, y);
        self.set_hover_group(k);
        self.with_group(k, |a| a.on_mouse_move(x, y));
    }

    /// The mouse moved to group `k`: the hovered item of the group it left (and its tooltip)
    /// goes, so an equal item of `k` (its first tab...) is hovered anew.
    fn set_hover_group(&mut self, k: usize) {
        let old = self.grp.hover;
        if k == old {
            return;
        }
        if old < self.group_count() {
            self.with_group(old, |a| a.set_hover(Hit::None));
        }
        self.grp.hover = k;
        self.invalidate();
    }

    pub fn route_wheel(&mut self, x: i32, y: i32, delta: i32, horizontal: bool) {
        let k = self.mouse_group(x, y);
        self.with_group(k, |a| a.on_wheel(x, y, delta, horizontal));
    }

    pub fn route_cursor(&mut self, x: i32, y: i32) -> Option<windows_sys::core::PCWSTR> {
        let k = self.mouse_group(x, y);
        self.with_group(k, |a| a.cursor_for(x, y))
    }

    /// The text of the tooltip of `h`, which belongs to the group under the mouse.
    pub fn group_tooltip(&mut self, h: Hit) -> Option<String> {
        let k = self.grp.hover.min(self.group_count() - 1);
        self.with_group(k, |a| a.tooltip_text(h))
    }

    /// Recomputes the hovered item after a scroll (see `paint`).
    pub fn route_hover(&mut self) {
        let (x, y) = self.mouse;
        let k = self.mouse_group(x, y);
        self.set_hover_group(k);
        self.with_group(k, |a| {
            let h = a.hit_test(x, y);
            if h != a.hover {
                a.set_hover(h);
                a.invalidate();
            }
        });
    }

    /// A mouse button went down at `x`, `y`: a click in another group makes it the active one
    /// first, so the click acts on it like on the active group.
    pub fn focus_group_at(&mut self, x: i32, y: i32) {
        if self.overlay.is_some() || self.group_count() < 2 || matches!(self.hit_test(x, y), Hit::Sash(_)) {
            return;
        }
        if let Some(k) = self.group_at(x, y).filter(|&k| k != self.grp.active) {
            self.focus = Focus::Main;
            self.set_active_group(k);
        }
    }

    // ------------------------------------------------------------ activating

    /// Makes group `k` the active one (it gets the keyboard when the editor area has it).
    pub fn set_active_group(&mut self, k: usize) {
        if k >= self.group_count() || k == self.grp.active || self.in_other_group() {
            return;
        }
        self.load_group(k);
        self.grp.active = k;
        self.note_history();
        self.explorer_auto_reveal();
        self.clamp_scroll(Area::Main);
        self.sync_term_focus();
        self.invalidate();
    }

    /// "View: Focus First / Second ... Editor Group": activates group `k` and gives it the
    /// keyboard.
    pub fn focus_group(&mut self, k: usize) {
        if k >= self.group_count() {
            return;
        }
        self.set_active_group(k);
        self.focus = Focus::Main;
        unsafe {
            windows_sys::Win32::UI::Input::KeyboardAndMouse::SetFocus(self.hwnd);
        }
        self.sync_term_focus();
        self.invalidate();
    }

    /// "View: Focus Next / Previous Editor Group", wrapping around.
    pub fn focus_group_by(&mut self, delta: i32) {
        let n = self.group_count() as i32;
        if n > 1 {
            self.focus_group((self.grp.active as i32 + delta).rem_euclid(n) as usize);
        }
    }

    /// Activates tab `i` of group `k`.
    pub fn activate_tab_in(&mut self, k: usize, i: usize) {
        if self.in_other_group() {
            return;
        }
        self.set_active_group(k);
        if k == self.grp.active {
            self.activate_tab(i);
        }
    }

    // ------------------------------------------------------------ adding and removing

    /// Inserts an empty group at `pos`, taking half the width of group `from`.
    fn insert_group(&mut self, pos: usize, from: usize) -> usize {
        let pos = pos.min(self.group_count());
        let half = self.grp.list.get(from).map(|g| g.size / 2.0).unwrap_or(SIZE);
        if let Some(g) = self.grp.list.get_mut(from) {
            g.size = half;
        }
        let id = self.grp.next_id;
        self.grp.next_id += 1;
        self.grp.list.insert(pos, EditorGroup::new(id, half));
        // the slots after it moved over by one
        for i in [&mut self.grp.active, &mut self.grp.cur, &mut self.grp.hover] {
            if *i >= pos {
                *i += 1;
            }
        }
        pos
    }

    /// Removes group `k` (which has no tabs). When it is the active group, its neighbor (the
    /// one on the left, else the one on the right) takes over.
    fn remove_group(&mut self, k: usize) {
        if self.group_count() < 2 || k >= self.group_count() || self.in_other_group() {
            return;
        }
        if k == self.grp.active {
            let to = if k > 0 { k - 1 } else { 1 };
            self.set_active_group(to);
            if self.tabs.is_empty() {
                self.focus = Focus::Main;
            }
        }
        let g = self.grp.list.remove(k);
        // the freed width goes to the neighbors, in proportion
        let n = self.group_count() as f32;
        for o in self.grp.list.iter_mut() {
            o.size += g.size / n;
        }
        for i in [&mut self.grp.active, &mut self.grp.cur] {
            if *i > k {
                *i -= 1;
            }
        }
        self.grp.hover = self.grp.active;
        self.layout();
        self.sync_term_focus();
        self.invalidate();
    }

    /// The current group's last tab was closed or moved away: it is removed (unless it is the
    /// only one) by `prune_empty_groups`.
    pub fn note_group_emptied(&mut self) {
        if self.tabs.is_empty() {
            let id = self.grp.list[self.grp.cur].id;
            self.grp.emptied.push(id);
        }
    }

    /// Removes the groups emptied since the last call (closing the last tab of a group closes
    /// the group, like VS Code's `workbench.editor.closeEmptyGroups`). Waits while another
    /// group's state is in `App` or `each_group` runs.
    pub fn prune_empty_groups(&mut self) {
        if self.grp.batch || self.in_other_group() || self.grp.emptied.is_empty() {
            return;
        }
        for id in std::mem::take(&mut self.grp.emptied) {
            if let Some(k) = self.grp.list.iter().position(|g| g.id == id) {
                if self.group_tabs(k).is_empty() {
                    self.remove_group(k);
                }
            }
        }
    }

    /// Back to one group (another folder opened): the other groups' tabs are dropped.
    pub fn reset_groups(&mut self) {
        self.load_group(self.grp.active);
        let a = self.grp.active;
        let mut keep = self.grp.list.swap_remove(a);
        keep.size = SIZE;
        self.grp.list = vec![keep];
        self.grp.active = 0;
        self.grp.cur = 0;
        self.grp.hover = 0;
        self.grp.emptied.clear();
    }

    /// Takes tab `i` out of the current group: the tab comes with its view and scroll
    /// position, and the most recently used tab takes over when it was the active one.
    fn take_tab(&mut self, i: usize) -> EditorTab {
        if i != self.tab_active {
            let t = self.tabs.remove(i);
            if i < self.tab_active {
                self.tab_active -= 1;
            }
            return t;
        }
        let mut t = self.tabs.remove(i);
        t.view = std::mem::replace(&mut self.view, MainView::Empty);
        t.scroll = self.scroll[Area::Main as usize];
        t.hscroll = self.hscroll;
        self.activate_recent_tab();
        t
    }

    /// Adds tab `t` to the current group at `at` (None: after the active tab) and activates it.
    fn put_tab(&mut self, mut t: EditorTab, at: Option<usize>) {
        // park the current view in its tab (a view without a tab, like the empty page, is dropped)
        let cur = std::mem::replace(&mut self.view, MainView::Empty);
        if let Some(a) = self.tabs.get_mut(self.tab_active) {
            a.view = cur;
            a.scroll = self.scroll[Area::Main as usize];
            a.hscroll = self.hscroll;
        }
        let pc = self.pinned_count();
        let (lo, hi) = if t.pinned { (0, pc) } else { (pc, self.tabs.len()) };
        let at = match at {
            Some(a) => a,
            None if t.pinned => pc,
            None if self.tabs.is_empty() => 0,
            None => self.tab_active + 1,
        }
        .clamp(lo, hi);
        t.preview = false;
        let view = std::mem::replace(&mut t.view, MainView::Empty);
        let (scroll, hscroll) = (t.scroll, t.hscroll);
        self.tabs.insert(at, t);
        self.tab_active = at;
        self.tabs[at].used = crate::tabs::next_use();
        self.view = view;
        self.scroll[Area::Main as usize] = scroll;
        self.hscroll = hscroll;
    }

    /// Moves tab `i` of the active group into group `k` (at `at`, None: after its active tab),
    /// which becomes the active group. A group left without tabs is removed, unless
    /// `keep_empty`.
    pub fn move_tab_to_group(&mut self, i: usize, k: usize, at: Option<usize>, keep_empty: bool) {
        if i >= self.tabs.len() || k >= self.group_count() || k == self.grp.active || self.in_other_group() {
            return;
        }
        let t = self.take_tab(i);
        if !keep_empty {
            self.note_group_emptied();
        }
        self.load_group(k);
        self.grp.active = k;
        self.put_tab(t, at);
        self.refresh_tab_view();
        self.focus = Focus::Main;
        self.note_history();
        self.explorer_auto_reveal();
        self.sync_term_focus();
        self.prune_empty_groups();
        self.layout();
        self.invalidate();
    }

    /// Moves tab `i` of the active group into a new group next to group `of` (on its right, or
    /// its left), which becomes the active group.
    pub fn split_tab_from(&mut self, i: usize, of: usize, right: bool, keep_empty: bool) {
        if i >= self.tabs.len() || self.in_other_group() {
            return;
        }
        let k = self.insert_group(of + right as usize, of);
        self.move_tab_to_group(i, k, None, keep_empty);
    }

    /// "View: Split Editor" (Ctrl+\) and "Split Right" / "Split Left" of a tab's menu: moves
    /// the tab into a new group beside the active one. A group left without tabs stays (empty,
    /// to open something else in it next to the tab).
    pub fn split_tab(&mut self, i: usize, right: bool) {
        let of = self.grp.active;
        self.split_tab_from(i, of, right, true);
    }

    /// "View: Move Editor into Left / Right Group" (Ctrl+Alt+Left / Right): moves tab `i` into
    /// the neighboring group, or into a new group there when there is none (and the tab isn't
    /// the group's only one).
    pub fn move_tab_dir(&mut self, i: usize, right: bool) {
        let a = self.grp.active;
        let k = if right { a + 1 } else { a.wrapping_sub(1) };
        if k < self.group_count() {
            self.move_tab_to_group(i, k, None, false);
        } else if self.tabs.len() > 1 {
            self.split_tab_from(i, a, right, false);
        }
    }

    /// "View: Close Editor Group": closes the active group's tabs (asking about unsaved
    /// changes and running terminals), then the group.
    pub fn close_group(&mut self) {
        if self.tabs.is_empty() {
            self.remove_group(self.grp.active);
            return;
        }
        let keys: Vec<String> = self.tabs.iter().map(|t| t.key.clone()).collect();
        self.close_keys(keys);
    }

    /// "View: Join All Editor Groups": moves the other groups' tabs into the active group.
    pub fn join_all_groups(&mut self) {
        if self.group_count() < 2 || self.in_other_group() {
            return;
        }
        let a = self.grp.active;
        let was_empty = self.tabs.is_empty();
        let others: Vec<EditorGroup> = {
            let mut v = Vec::new();
            for k in (0..self.group_count()).rev().filter(|&k| k != a) {
                v.push(self.grp.list.remove(k));
            }
            v.reverse();
            v
        };
        self.grp.active = 0;
        self.grp.cur = 0;
        self.grp.hover = 0;
        self.grp.list[0].size = SIZE;
        for mut g in others {
            if let Some(t) = g.tabs.get_mut(g.tab_active) {
                t.view = std::mem::replace(&mut g.view, MainView::Empty);
                t.scroll = g.scroll;
                t.hscroll = g.hscroll;
            }
            for t in g.tabs {
                let pc = self.pinned_count();
                let at = if t.pinned { pc } else { self.tabs.len() };
                self.tabs.insert(at, t);
                if !was_empty && at <= self.tab_active {
                    self.tab_active += 1;
                }
            }
        }
        // an empty group took tabs: the first one shows
        if was_empty && !self.tabs.is_empty() {
            let i = (0..self.tabs.len()).max_by_key(|&k| self.tabs[k].used).unwrap_or(0);
            let t = &mut self.tabs[i];
            self.view = std::mem::replace(&mut t.view, MainView::Empty);
            self.scroll[Area::Main as usize] = t.scroll;
            self.hscroll = t.hscroll;
            self.tab_active = i;
        }
        self.grp.emptied.clear();
        self.layout();
        self.sync_term_focus();
        self.invalidate();
    }

    /// "View: Reset Editor Group Sizes" (and a double click on the line between two groups).
    pub fn even_group_sizes(&mut self) {
        for g in self.grp.list.iter_mut() {
            g.size = SIZE;
        }
        self.layout();
    }

    /// Runs the editor group commands; false for other commands.
    pub fn group_exec(&mut self, c: Cmd) -> bool {
        let i = self.tab_active;
        let has_tab = i < self.tabs.len();
        match c {
            Cmd::SplitEditor if has_tab => self.split_tab(i, true),
            Cmd::MoveEditorLeft if has_tab => self.move_tab_dir(i, false),
            Cmd::MoveEditorRight if has_tab => self.move_tab_dir(i, true),
            Cmd::SplitEditor | Cmd::MoveEditorLeft | Cmd::MoveEditorRight => {}
            Cmd::FocusGroup1 => self.focus_group(0),
            Cmd::FocusGroup2 => self.focus_group(1),
            Cmd::FocusGroup3 => self.focus_group(2),
            Cmd::FocusGroup4 => self.focus_group(3),
            Cmd::FocusNextGroup => self.focus_group_by(1),
            Cmd::FocusPrevGroup => self.focus_group_by(-1),
            Cmd::CloseGroup if self.group_count() > 1 => self.close_group(),
            Cmd::CloseGroup => {}
            Cmd::JoinAllGroups => self.join_all_groups(),
            Cmd::EvenGroupSizes => self.even_group_sizes(),
            _ => return false,
        }
        true
    }

    // ------------------------------------------------------------ layout and painting

    /// Splits the editor area (`l.editor`, its tabs in `l.editor_header`) into the groups'
    /// columns, with a 1px line between two groups.
    pub fn layout_groups(&mut self) {
        let n = self.group_count();
        let (ed, hd) = (self.l.editor, self.l.editor_header);
        let avail = (rw(&ed) - (n as i32 - 1)).max(0);
        let total: f32 = self.grp.list.iter().map(|g| g.size.max(0.01)).sum();
        let mut x = ed.left;
        for k in 0..n {
            let last = k + 1 == n;
            let w = if last { (ed.right - x).max(0) } else { (avail as f32 * self.grp.list[k].size.max(0.01) / total).round() as i32 };
            let main = rect(x, ed.top, x + w, ed.bottom);
            let hl = if k == 0 { hd.left } else { x.max(hd.left) };
            let hr = if last { hd.right } else { (x + w).min(hd.right) };
            let header = if rh(&hd) > 0 { rect(hl, hd.top, hr.max(hl), hd.bottom) } else { hd };
            if k == self.grp.cur {
                (self.l.main, self.l.main_header, self.l.main_body) = (main, header, main);
            } else {
                let g = &mut self.grp.list[k];
                (g.main, g.header, g.body) = (main, header, main);
            }
            x += w + 1;
        }
    }

    /// Paints every group: its tabs, header actions and view. The others than the one under
    /// the mouse show no hover effects, and the others than the active one no focus.
    pub fn paint_groups(&mut self, g: &Gfx) {
        let n = self.group_count();
        for k in 0..n {
            let hovered = k == self.grp.hover;
            let other = k != self.grp.active;
            self.with_group(k, |a| {
                let hover = if hovered { a.hover } else { std::mem::replace(&mut a.hover, Hit::None) };
                let link = if hovered { None } else { a.link.take() };
                let focus = if other { std::mem::replace(&mut a.focus, Focus::Changes) } else { a.focus };
                if other {
                    a.clamp_scroll(Area::Main);
                }
                a.paint_main(g);
                a.hover = hover;
                if link.is_some() {
                    a.link = link;
                }
                a.focus = focus;
            });
        }
        if n < 2 {
            return;
        }
        // the lines between the groups, which are also the sashes that resize them
        let (ed, hd) = (self.l.editor, self.l.editor_header);
        for k in 0..n - 1 {
            let x = self.group_rects(k).0.right;
            g.vline(x, ed.top, ed.bottom, self.t.border);
            if x > hd.left && x < hd.right {
                g.vline(x, hd.top, hd.bottom, self.t.border);
            }
            self.hits.push((rect(x - self.s(2), ed.top, x + self.s(3), ed.bottom), Hit::Sash(Sash::Group(k))));
        }
    }

    /// Where the tab being dragged would go if dropped at `x`, `y`, and the area to highlight:
    /// another group's tab strip or the middle of its area moves it into that group, the left
    /// or right quarter of a group's area into a new group on that side.
    pub fn tab_drop_target(&self, x: i32, y: i32) -> Option<(TabDrop, RECT)> {
        let Some(Drag::Tab(i, _, true)) = self.drag else { return None };
        let own = self.grp.active;
        for k in 0..self.group_count() {
            let (main, header, _) = self.group_rects(k);
            if contains(&header, x, y) {
                if k == own {
                    return None;
                }
                // before the first tab whose middle is right of the mouse
                let mut at = None;
                for (r, h) in &self.hits {
                    if let Hit::Tab(t) = *h {
                        if r.left >= header.left && r.right <= header.right && (r.left + r.right) / 2 > x {
                            at = Some(at.map_or(t, |a: usize| a.min(t)));
                        }
                    }
                }
                let at = at.unwrap_or(self.group_tabs(k).len());
                return Some((TabDrop::Into(k, Some(at)), main));
            }
            if contains(&main, x, y) {
                let (w, fx) = (rw(&main), x - main.left);
                let edge = w / 4;
                let side = if fx < edge { Some(false) } else if fx >= w - edge { Some(true) } else { None };
                if let Some(right) = side {
                    // a group's only tab doesn't split away from it
                    if k == own && self.tabs.len() < 2 && i < self.tabs.len() {
                        return None;
                    }
                    let half = if right { rect(main.left + w / 2, main.top, main.right, main.bottom) } else { rect(main.left, main.top, main.left + w / 2, main.bottom) };
                    return Some((TabDrop::Split(k, right), half));
                }
                if k == own {
                    return None;
                }
                return Some((TabDrop::Into(k, None), main));
            }
        }
        None
    }

    /// Drops dragged tab `i` (of the active group) at `x`, `y`; false when that isn't a drop
    /// target (the tab stays where the drag left it).
    pub fn drop_tab(&mut self, i: usize, x: i32, y: i32) -> bool {
        let Some((target, _)) = self.tab_drop_target(x, y) else { return false };
        self.drag = None;
        match target {
            TabDrop::Into(k, at) => self.move_tab_to_group(i, k, at, false),
            TabDrop::Split(k, right) => self.split_tab_from(i, k, right, false),
        }
        true
    }

    /// The drop target of a tab being dragged, outlined with the accent color.
    pub fn paint_tab_drop(&self, g: &Gfx) {
        let (x, y) = self.mouse;
        let Some((_, r)) = self.tab_drop_target(x, y) else { return };
        let b = self.s(2);
        let c = self.t.accent;
        g.fill(&rect(r.left, r.top, r.right, r.top + b), c);
        g.fill(&rect(r.left, r.bottom - b, r.right, r.bottom), c);
        g.fill(&rect(r.left, r.top, r.left + b, r.bottom), c);
        g.fill(&rect(r.right - b, r.top, r.right, r.bottom), c);
    }

    /// Resizes groups `k` and `k + 1` by dragging the line between them: `orig` was group
    /// `k`'s width when the drag started at `start`.
    pub fn drag_group_sash(&mut self, k: usize, start: i32, orig: i32, x: i32) {
        if k + 1 >= self.group_count() {
            return;
        }
        let (a, b) = (rw(&self.group_rects(k).0), rw(&self.group_rects(k + 1).0));
        let pair = a + b;
        let min = self.s(160).min(pair / 2);
        let w = (orig + x - start).clamp(min, (pair - min).max(min));
        let sum = self.grp.list[k].size + self.grp.list[k + 1].size;
        self.grp.list[k].size = sum * w as f32 / pair.max(1) as f32;
        self.grp.list[k + 1].size = sum - self.grp.list[k].size;
        self.layout();
    }
}
