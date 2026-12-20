//! Layout, painting (GDI, double buffered) and input handling.

use std::ptr::null_mut;

use windows_sys::Win32::Foundation::{HWND, POINT, RECT};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::app::*;
use crate::branches::{self, BRow};
use crate::diff::LK;
use crate::git::{self, Group, Kind, RefKind};
use crate::graph::{self, Seg};
use crate::win::{self, contains, rect, rh, rw, xywh, Gfx, MenuItem, DT_LINE};

// Segoe Fluent Icons / MDL2 glyphs
const I_ADD: char = '\u{E710}';
const I_REMOVE: char = '\u{E738}';
const I_UNDO: char = '\u{E7A7}';
const I_REFRESH: char = '\u{E72C}';
const I_CHECK: char = '\u{E73E}';
const I_MORE: char = '\u{E712}';
const I_DOWN: char = '\u{E70D}';
const I_RIGHT: char = '\u{E76C}';
const I_OPEN: char = '\u{E8E5}';
const I_UP_ARROW: char = '\u{E74A}';
const I_DOWN_ARROW: char = '\u{E74B}';
const I_BACK: char = '\u{E72B}';
const I_CLOSE: char = '\u{E711}';
const I_COPY: char = '\u{E8C8}';
const I_INFO: char = '\u{E946}';
const I_WARN: char = '\u{E7BA}';
const I_ERROR: char = '\u{E783}';
const I_SYNC: char = '\u{E895}';
const I_UPLOAD: char = '\u{E898}';
const I_DOWNLOAD: char = '\u{E896}';
const I_CLOUD: char = '\u{E753}';
const I_DOC: char = '\u{E8A5}';
const I_SC: char = '\u{E8D4}';
const I_SEARCH: char = '\u{E721}';
const I_FOLDER: char = '\u{E8B7}';
const I_NEW_FILE: char = '\u{E8A5}';
const I_NEW_FOLDER: char = '\u{E8F4}';
/// Unsaved changes marker on an editor tab.
const I_DIRTY: char = '\u{25CF}';
/// Indent per tree level in the Changes view (unscaled pixels).
pub const TREE_INDENT: i32 = 12;
const I_TAG: char = '\u{E8EC}';
const I_PIN: char = '\u{E718}';
const I_DELETE: char = '\u{E74D}';

pub struct Menu {
    pub acts: Vec<Option<Box<dyn FnOnce(&mut App)>>>,
}

impl Menu {
    pub fn new() -> Menu {
        Menu { acts: Vec::new() }
    }
    pub fn it(&mut self, label: &str, f: impl FnOnce(&mut App) + 'static) -> MenuItem {
        self.acts.push(Some(Box::new(f)));
        win::item(label, self.acts.len() - 1)
    }
    pub fn it_if(&mut self, label: &str, enabled: bool, f: impl FnOnce(&mut App) + 'static) -> MenuItem {
        self.acts.push(Some(Box::new(f)));
        win::item_if(label, self.acts.len() - 1, enabled)
    }
    pub fn check(&mut self, label: &str, checked: bool, f: impl FnOnce(&mut App) + 'static) -> MenuItem {
        self.acts.push(Some(Box::new(f)));
        win::item_checked(label, self.acts.len() - 1, checked)
    }
    /// Menu item that runs command `c`, showing its keyboard shortcut.
    pub fn cmd(&mut self, label: &str, c: Cmd) -> MenuItem {
        self.cmd_if(label, true, c)
    }
    pub fn cmd_if(&mut self, label: &str, enabled: bool, c: Cmd) -> MenuItem {
        self.it_if(&with_key(label, c), enabled, move |a| a.exec(c))
    }
    pub fn check_cmd(&mut self, label: &str, checked: bool, c: Cmd) -> MenuItem {
        self.check(&with_key(label, c), checked, move |a| a.exec(c))
    }
}

/// Appends the keyboard shortcut of `c` to a menu label (after a tab, so the menu
/// right-aligns it), unless the label already has one.
fn with_key(label: &str, c: Cmd) -> String {
    let key = crate::app::cmd_key(c);
    if key.is_empty() || label.contains('\t') {
        label.to_string()
    } else {
        format!("{label}\t{key}")
    }
}

fn sub(label: &str, items: Vec<MenuItem>) -> MenuItem {
    MenuItem::Sub { label: label.into(), items }
}

fn expand_tabs(s: &str) -> Vec<u16> {
    let mut out = Vec::with_capacity(s.len());
    let mut col = 0usize;
    for ch in s.trim_end_matches('\r').chars() {
        if ch == '\t' {
            let n = 4 - col % 4;
            for _ in 0..n {
                out.push(b' ' as u16);
            }
            col += n;
        } else {
            let mut b = [0u16; 2];
            out.extend_from_slice(ch.encode_utf16(&mut b));
            col += 1;
        }
    }
    out
}

impl App {
    // ================================================================ layout

    pub fn client(&self) -> RECT {
        let mut r = rect(0, 0, 0, 0);
        unsafe {
            GetClientRect(self.hwnd, &mut r);
        }
        r
    }

    pub fn layout(&mut self) {
        let c = self.client();
        let (w, h) = (rw(&c), rh(&c));
        let sb = self.s(22);
        let ab = self.s(48);
        // title bar row: the window has no native caption (see `nc_calc_size` in main.rs)
        let th = self.s(TITLE_H);
        let sw = self.s(self.st.sidebar_w).clamp(self.s(180), (w - ab - self.s(260)).max(self.s(180)));
        let right = self.st.sidebar_right;
        // activity bar on the outer edge, side bar next to it, main area takes the rest
        let ax = if right { w - ab } else { 0 };
        let sx = if right { w - ab - sw } else { ab };
        let mut l = Layout::default();
        let mode = self.panel_mode();
        let out_h = if self.st.output_visible { self.s(self.st.output_h).clamp(self.s(80), (h - th - sb - self.s(150)).max(self.s(80))) } else { 0 };
        // a full width panel runs under the activity bar and the side bar too
        let side_bottom = if mode == PanelMode::FullWidth { h - sb - out_h } else { h - sb };
        l.status = rect(0, h - sb, w, h);
        l.titlebar = rect(0, 0, w, th);
        let cw = self.s(46);
        l.captions = rect(w - cw * 3, 0, w, th);
        l.activity = rect(ax, th, ax + ab, side_bottom);
        l.sidebar = rect(sx, th, sx + sw, side_bottom);
        l.title = rect(sx, th, sx + sw, th + self.s(35));
        // sidebar sections, top to bottom: Repositories (when the folder has several, see
        // `repos.rs`), Changes, Graph, Branches. Changes and Graph share the flexible space
        // (graph_split); Repositories fits its rows and Branches keeps its own height at the bottom.
        let hdr = self.s(22);
        let bottom = l.sidebar.bottom;
        let mut avail_top = l.title.bottom;
        if self.repos_section() {
            l.repos_header = rect(sx, avail_top, sx + sw, avail_top + hdr);
            let (n, more) = self.repos_rows();
            // never more than a third of the side bar: Changes, Graph and Branches need room
            let fit = ((bottom - avail_top) / 3 / self.s(22)).max(1);
            let rows = if self.st.repos_open { ((n + more as usize) as i32).min(fit) } else { 0 };
            l.repos = rect(sx, l.repos_header.bottom, sx + sw, l.repos_header.bottom + rows * self.s(22));
            avail_top = l.repos.bottom;
        }
        l.changes_header = rect(sx, avail_top, sx + sw, avail_top + self.s(22));
        // a long message grows the box, but never past the side bar (a tall Full Width panel
        // leaves it short): the box is a child window and would cover the panel
        // the commit message length hint (`scm.rs`) takes a row under the text, inside the box
        let hint_h = if self.scm.hint.is_some() { self.s(20) } else { 0 };
        let edit_h = (self.edit_lines * self.s(18) + self.s(8)).min((bottom - avail_top - self.s(22 + 4 + 40)).max(self.s(26))) + hint_h;
        l.edit = rect(sx + self.s(20), l.changes_header.bottom + self.s(4), sx + sw - self.s(12), l.changes_header.bottom + self.s(4) + edit_h);
        let has_button = self.repo.is_some();
        l.button = if has_button { rect(l.edit.left, l.edit.bottom + self.s(6), l.edit.right, l.edit.bottom + self.s(6) + self.s(28)) } else { rect(l.edit.left, l.edit.bottom, l.edit.right, l.edit.bottom) };
        // Changes keeps room for about three rows below the commit button
        let graph_min = if self.st.graph_open { self.s(80) } else { 0 };
        // ... unless the window is too short for that next to the other section headers
        let changes_min = (l.button.bottom + self.s(6) + self.s(66)).min(bottom - hdr * 2 - graph_min);
        let br_h = if self.st.branches_open { self.s(self.st.branches_h).max(self.s(44)) } else { 0 };
        let br_h = br_h.min((bottom - hdr * 2 - graph_min - changes_min).max(0));
        l.branches_header = rect(sx, bottom - br_h - hdr, sx + sw, bottom - br_h);
        l.branches = rect(sx, l.branches_header.bottom, sx + sw, bottom);
        if self.st.graph_open {
            let flex = (l.branches_header.top - avail_top - hdr).max(0);
            let split = avail_top + (flex as f32 * self.st.graph_split) as i32;
            let split = split.clamp(changes_min, (l.branches_header.top - hdr - graph_min).max(changes_min));
            l.graph_header = rect(sx, split, sx + sw, split + hdr);
            l.graph = rect(sx, l.graph_header.bottom, sx + sw, l.branches_header.top.max(l.graph_header.bottom));
        } else {
            l.graph_header = rect(sx, l.branches_header.top - hdr, sx + sw, l.branches_header.top);
            l.graph = rect(sx, l.graph_header.bottom, sx + sw, l.graph_header.bottom);
        }
        l.changes = rect(sx, l.button.bottom + self.s(6), sx + sw, l.graph_header.top.max(l.button.bottom + self.s(6)));
        // main area, with a 1px border between it and the side bar; a hidden side bar
        // gives its space to the main area (the activity bar stays)
        let side = self.st.sidebar_visible;
        let (mx, mr) = match (side, right) {
            (true, true) => (0, l.sidebar.left - 1),
            (true, false) => (l.sidebar.right + 1, w),
            (false, true) => (0, l.activity.left),
            (false, false) => (l.activity.right, w),
        };
        if !side {
            let z = rect(0, 0, 0, 0);
            (l.sidebar, l.title, l.changes_header, l.edit, l.button, l.changes) = (z, z, z, z, z, z);
            (l.graph_header, l.graph, l.branches_header, l.branches) = (z, z, z, z);
            (l.repos_header, l.repos) = (z, z);
        }
        // Explorer view: one section with the repository's folder tree; the Search view has
        // its own layout (see `search.rs`)
        let explorer = side && self.st.side_view == 1;
        let search = side && self.st.side_view == 2;
        if search {
            let z = rect(0, 0, 0, 0);
            (l.changes_header, l.edit, l.button, l.changes) = (z, z, z, z);
            (l.graph_header, l.graph, l.branches_header, l.branches) = (z, z, z, z);
            (l.repos_header, l.repos) = (z, z);
        }
        if explorer {
            let z = rect(0, 0, 0, 0);
            let top = l.title.bottom;
            l.explorer_header = rect(sx, top, sx + sw, top + hdr);
            l.explorer = rect(sx, l.explorer_header.bottom, sx + sw, l.sidebar.bottom);
            (l.changes_header, l.edit, l.button, l.changes) = (z, z, z, z);
            (l.graph_header, l.graph, l.branches_header, l.branches) = (z, z, z, z);
            (l.repos_header, l.repos) = (z, z);
        }
        l.main = rect(mx, th, mr, h - sb - out_h);
        l.output = rect(mx, l.main.bottom, mr, h - sb);
        match mode {
            PanelMode::Normal => {}
            PanelMode::FullWidth => l.output = rect(0, h - sb - out_h, w, h - sb),
            PanelMode::FullHeight => {
                l.main = rect(mx, th, mr, th);
                l.output = rect(mx, th, mr, h - sb);
            }
            PanelMode::FullScreen => {
                let z = rect(0, 0, 0, 0);
                l.main = z;
                l.output = rect(0, th, w, h - sb);
                (l.activity, l.sidebar, l.title, l.changes_header, l.edit, l.button, l.changes) = (z, z, z, z, z, z, z);
                (l.graph_header, l.graph, l.branches_header, l.branches) = (z, z, z, z);
                (l.explorer_header, l.explorer) = (z, z);
                (l.repos_header, l.repos) = (z, z);
            }
        }
        l.search = rect(0, 0, 0, 0);
        // the editor tabs sit in the title bar above the main area, between the app icon
        // (in the activity bar's column) and the caption buttons
        l.main_header = if rh(&l.main) > 0 { rect(l.main.left.max(ab), 0, l.main.right.min(l.captions.left), th) } else { rect(0, 0, 0, 0) };
        l.main_body = l.main;
        l.editor = l.main;
        l.editor_header = l.main_header;
        l.output_body = rect(l.output.left, l.output.top + self.s(35), l.output.right, l.output.bottom);
        self.l = l;
        // the editor area's columns, one per editor group
        self.layout_groups();
        if search && mode != PanelMode::FullScreen {
            self.l.search = self.search_list_rect();
        }
        self.search_place();
        unsafe {
            let show = self.repo.is_some() && mode != PanelMode::FullScreen && side && !explorer && !search && l.edit.bottom <= l.sidebar.bottom;
            ShowWindow(self.commit_edit, if show { SW_SHOW } else { SW_HIDE });
            let pad_x = self.s(6);
            let pad_y = self.s(4);
            MoveWindow(self.commit_edit, l.edit.left + pad_x, l.edit.top + pad_y, (rw(&l.edit) - pad_x * 2).max(10), (rh(&l.edit) - pad_y * 2 - hint_h).max(10), 1);
        }
        for a in [Area::Explorer, Area::Search, Area::Changes, Area::Branches, Area::Graph, Area::Main, Area::Output] {
            self.clamp_scroll(a);
        }
        self.resize_terminal();
        self.layout_overlay_edit();
        self.invalidate();
    }

    /// Shows / hides the primary side bar (the activity bar stays).
    pub fn set_sidebar_visible(&mut self, visible: bool) {
        self.st.sidebar_visible = visible;
        if !visible && matches!(self.focus, Focus::Changes | Focus::Graph | Focus::Branches | Focus::Explorer | Focus::Search) {
            self.focus = Focus::Main;
            unsafe {
                if GetFocus() == self.commit_edit {
                    SetFocus(self.hwnd);
                }
            }
        }
        self.st.save();
        self.layout();
    }

    /// Effective panel size mode (Normal while the panel is hidden).
    pub fn panel_mode(&self) -> PanelMode {
        if self.st.output_visible { PanelMode::from_u8(self.st.panel_mode) } else { PanelMode::Normal }
    }

    /// Sets the panel size mode; a maximized mode is remembered for the maximize toggle.
    pub fn set_panel_mode(&mut self, m: PanelMode) {
        if m != PanelMode::Normal {
            self.st.panel_max = m as u8;
        }
        self.st.panel_mode = m as u8;
        // the lists may be covered now, so keys go to the terminal
        if m != PanelMode::Normal && self.st.panel_terminal && (self.focus != Focus::Terminal || self.term_editor_focus) {
            self.focus = Focus::Terminal;
            self.term_editor_focus = false;
            unsafe {
                SetFocus(self.hwnd);
            }
        }
        if !self.st.output_visible {
            self.st.output_visible = true;
            if self.st.panel_terminal && self.panel_term_count() == 0 {
                self.st.save();
                self.show_terminal(true);
                return;
            }
        }
        self.st.save();
        self.layout();
    }

    /// Maximize / restore button: toggles between the normal size and the last maximized mode.
    pub fn toggle_panel_max(&mut self) {
        let m = if self.panel_mode() != PanelMode::Normal {
            PanelMode::Normal
        } else {
            match PanelMode::from_u8(self.st.panel_max) {
                PanelMode::Normal => PanelMode::FullHeight,
                x => x,
            }
        };
        self.set_panel_mode(m);
    }

    pub fn panel_size_menu(&mut self, m: &mut Menu) -> Vec<MenuItem> {
        let cur = self.panel_mode();
        [(PanelMode::Normal, "Normal Size"), (PanelMode::FullWidth, "Full Width"), (PanelMode::FullHeight, "Full Height (Maximized)"), (PanelMode::FullScreen, "Full Screen")]
            .into_iter()
            .map(|(pm, label)| m.check(label, cur == pm, move |a| a.set_panel_mode(pm)))
            .collect()
    }

    pub fn edit_changed(&mut self) {
        let lines = unsafe { SendMessageW(self.commit_edit, 0x00BA /* EM_GETLINECOUNT */, 0, 0) } as i32;
        let lines = lines.clamp(1, 10);
        if lines != self.edit_lines {
            self.edit_lines = lines;
            self.layout();
        }
        unsafe {
            InvalidateRect(self.commit_edit, std::ptr::null(), 1);
        }
        self.commit_validate();
    }

    fn overlay_box(&self) -> RECT {
        let c = self.client();
        let w = self.s(600).min((rw(&c) as f32 * 0.62) as i32).max(self.s(320));
        let x = (rw(&c) - w) / 2;
        xywh(x, self.l.titlebar.bottom + self.s(8), w, self.s(42))
    }

    pub fn layout_overlay_edit(&mut self) {
        if self.overlay.is_none() {
            return;
        }
        let b = self.overlay_box();
        unsafe {
            MoveWindow(self.overlay_edit, b.left + self.s(12), b.top + self.s(11), rw(&b) - self.s(24), self.s(20), 1);
        }
    }

    pub fn show_overlay_edit(&mut self, placeholder: &str, value: &str) {
        let p = win::wz(placeholder);
        unsafe {
            SendMessageW(self.overlay_edit, 0x1501 /* EM_SETCUEBANNER */, 1, p.as_ptr() as isize);
        }
        win::set_text(self.overlay_edit, value);
        self.layout_overlay_edit();
        unsafe {
            ShowWindow(self.overlay_edit, SW_SHOW);
            SetFocus(self.overlay_edit);
            SendMessageW(self.overlay_edit, 0x00B1 /* EM_SETSEL */, 0, -1);
        }
        self.invalidate();
    }

    pub fn hide_overlay_edit(&mut self) {
        unsafe {
            ShowWindow(self.overlay_edit, SW_HIDE);
        }
    }

    // ================================================================ scrolling

    fn area_rect(&self, a: Area) -> RECT {
        match a {
            Area::Changes => self.l.changes,
            Area::Graph => self.l.graph,
            Area::Branches => self.l.branches,
            Area::Explorer => self.l.explorer,
            Area::Search => self.l.search,
            Area::Main => self.l.main_body,
            Area::Output => self.l.output_body,
            Area::Pick => {
                let b = self.overlay_box();
                rect(b.left, b.bottom, b.right, b.bottom + self.pick_visible_rows() * self.s(22))
            }
        }
    }

    /// The rows Page Up / Page Down move by in a side-bar list: the rows in view less one, like
    /// VS Code's lists.
    pub fn page_rows(&self, a: Area) -> usize {
        ((rh(&self.area_rect(a)) / self.s(22).max(1)).max(2) - 1) as usize
    }

    fn pick_visible_rows(&self) -> i32 {
        if let Some(Overlay { kind: OverlayKind::Pick { filtered, .. } }) = &self.overlay {
            (filtered.len() as i32).min(15)
        } else {
            0
        }
    }

    fn content_h(&self, a: Area) -> i32 {
        let rh22 = self.s(22);
        match a {
            Area::Changes => self.crows.len() as i32 * rh22,
            Area::Branches => self.brows.len() as i32 * rh22,
            Area::Explorer => self.ex.rows.len() as i32 * rh22,
            Area::Search => self.srch.rows.len() as i32 * rh22,
            Area::Graph => (self.commits.len() as i32 + if self.has_more { 1 } else { 0 }) * rh22,
            Area::Main => match &self.view {
                MainView::Diff(d) => crate::wrap::vtotal(self.wrap_map(), d.rows.len()) as i32 * self.line_h() + self.s(8) + self.hbar().map_or(0, |_| self.s(10)),
                MainView::File(f) => crate::wrap::vtotal(self.wrap_map(), f.lines.len() + f.conflicts.len()) as i32 * self.line_h() + self.s(8) + self.hbar().map_or(0, |_| self.s(10)),
                MainView::Commit(c) => self.commit_header_h(c) + c.files.len() as i32 * rh22 + self.s(8),
                _ => 0,
            },
            Area::Output => git::log_len() as i32 * self.fonts.mono_small_h + self.s(8),
            Area::Pick => {
                if let Some(Overlay { kind: OverlayKind::Pick { filtered, .. } }) = &self.overlay {
                    filtered.len() as i32 * rh22
                } else {
                    0
                }
            }
        }
    }

    pub fn clamp_scroll(&mut self, a: Area) {
        if a == Area::Main {
            self.wrap_update();
            // a diff or read-only file whose longest line got shorter than the view (inline
            // mode, a wider window, word wrap) must not stay scrolled sideways with no scroll
            // bar to come back; the editor may scroll past the longest line to show the caret
            let editor = matches!(&self.view, MainView::File(f) if f.ed.editable);
            if !editor {
                self.hscroll = self.hscroll.clamp(0, self.diff_hscroll_max().max(0));
            }
        }
        let view = rh(&self.area_rect(a));
        let max = (self.content_h(a) - view).max(0);
        let s = &mut self.scroll[a as usize];
        *s = (*s).clamp(0, max);
    }

    pub fn scroll_by(&mut self, a: Area, dy: i32) {
        self.scroll[a as usize] += dy;
        self.clamp_scroll(a);
        self.invalidate();
    }

    pub fn reveal_row(&mut self, a: Area, row: usize) {
        let rh22 = if a == Area::Main { self.line_h() } else { self.s(22) };
        // a row of the main view starts at its first visual row with word wrap
        let row = if a == Area::Main { crate::wrap::vrow(self.wrap_map(), row) } else { row };
        let top = row as i32 * rh22;
        let view = rh(&self.area_rect(a));
        let s = self.scroll[a as usize];
        if top < s {
            self.scroll[a as usize] = top;
        } else if top + rh22 > s + view {
            self.scroll[a as usize] = top + rh22 - view;
        }
        self.clamp_scroll(a);
    }

    /// The main view's horizontal scroll bar: its track, the thumb's width and the widest
    /// scroll; None when the text fits (or wraps).
    fn hbar(&self) -> Option<(RECT, i32, i32)> {
        if !matches!(self.view, MainView::File(_) | MainView::Diff(_)) || self.wrapping() {
            return None;
        }
        let max = self.diff_hscroll_max();
        if max <= 0 {
            return None;
        }
        let b = self.l.main_body;
        // under the text of a file (right of the line numbers), under both sides of a diff
        let left = match &self.view {
            MainView::File(f) => b.left + self.gutter_w(f.lines.len()),
            _ => b.left,
        };
        let track = rect(left, b.bottom - self.s(10), b.right - self.s(10), b.bottom);
        let tw = rw(&track);
        if tw < self.s(40) || rh(&b) < self.s(40) {
            return None;
        }
        let thumb = ((tw as f32 * tw as f32 / (tw + max) as f32) as i32).clamp(self.s(20), tw);
        Some((track, thumb, max))
    }

    fn draw_hscrollbar(&mut self, g: &Gfx) {
        let Some((track, tw, max)) = self.hbar() else { return };
        let x = track.left + ((rw(&track) - tw) as f32 * self.hscroll.min(max) as f32 / max as f32) as i32;
        let thumb = rect(x, track.top, x + tw, track.bottom);
        let hot = self.hover == Hit::HThumb || matches!(self.drag, Some(Drag::HThumb(..)));
        g.fill(&thumb, if hot { self.t.scroll_thumb_hover } else { self.t.scroll_thumb });
        self.hits.push((track, Hit::HTrack));
        self.hits.push((thumb, Hit::HThumb));
    }

    pub fn draw_scrollbar(&mut self, g: &Gfx, a: Area) {
        let r = self.area_rect(a);
        let content = self.content_h(a);
        let view = rh(&r);
        if content <= view || view <= 0 {
            return;
        }
        let w = self.s(10);
        let th = ((view as f32 * view as f32 / content as f32) as i32).max(self.s(20));
        let ty = r.top + ((view - th) as f32 * self.scroll[a as usize] as f32 / (content - view) as f32) as i32;
        let thumb = rect(r.right - w, ty, r.right, ty + th);
        let hot = self.hover == Hit::Thumb(a) || matches!(self.drag, Some(Drag::Thumb(x, _, _)) if x == a);
        g.fill(&thumb, if hot { self.t.scroll_thumb_hover } else { self.t.scroll_thumb });
        if a == Area::Main {
            self.paint_find_marks(g, r, content);
            self.paint_change_marks(g, r, content);
        }
        self.hits.push((thumb, Hit::Thumb(a)));
    }

    // ================================================================ painting

    pub fn paint(&mut self, hdc: HDC) {
        let c = self.client();
        let (w, h) = (rw(&c).max(1), rh(&c).max(1));
        unsafe {
            if self.buf.0.is_null() || self.buf.2 != w || self.buf.3 != h {
                if !self.buf.0.is_null() {
                    DeleteObject(self.buf.1 as HGDIOBJ);
                    DeleteDC(self.buf.0);
                }
                let mdc = CreateCompatibleDC(hdc);
                let bmp = CreateCompatibleBitmap(hdc, w, h);
                SelectObject(mdc, bmp as HGDIOBJ);
                self.buf = (mdc, bmp, w, h);
            }
        }
        let g = Gfx { dc: self.buf.0 };
        self.hits.clear();
        // content that shrank (a commit, a reload) leaves no list scrolled into empty space
        for a in [Area::Changes, Area::Graph, Area::Branches, Area::Explorer, Area::Search, Area::Main, Area::Output] {
            self.clamp_scroll(a);
        }
        g.fill(&c, self.t.editor);
        self.paint_titlebar(&g);
        let mode = self.panel_mode();
        if mode != PanelMode::FullScreen {
            self.paint_activity(&g);
            if self.st.sidebar_visible {
                if self.st.side_view == 1 {
                    self.paint_explorer(&g);
                } else if self.st.side_view == 2 {
                    self.paint_search(&g);
                } else {
                    self.paint_sidebar(&g);
                }
            }
        }
        if !matches!(mode, PanelMode::FullHeight | PanelMode::FullScreen) {
            self.paint_groups(&g);
            self.paint_tab_drop(&g);
        }
        // the side bar's resize sash, over the rows on both sides of its edge
        if mode != PanelMode::FullScreen && self.st.sidebar_visible {
            let l = self.l;
            let edge = if self.st.sidebar_right { l.sidebar.left - 1 } else { l.sidebar.right };
            self.hits.push((rect(edge - self.s(2), l.sidebar.top, edge + self.s(3), l.sidebar.bottom), Hit::Sash(Sash::Sidebar)));
        }
        if self.st.output_visible {
            self.paint_output(&g);
        }
        self.paint_status(&g);
        self.paint_toasts(&g);
        self.paint_overlay(&g);
        self.paint_tip(&g);
        unsafe {
            BitBlt(hdc, 0, 0, w, h, self.buf.0, 0, 0, SRCCOPY);
        }
        self.find_place();
        self.search_place();
        self.clip_edits();
        // after a wheel scroll: hover (highlight, row actions, tooltip) follows what is now under
        // the pointer; one more paint shows it
        if std::mem::take(&mut self.hover_stale) && self.drag.is_none() {
            self.route_hover();
        }
    }

    /// The commit box and the find widget's boxes are child windows, so they draw on top of
    /// anything painted on the main window, including overlays (command palette, quick pick,
    /// input box, dialog) and tooltips. While one covers them, the covered part is cut out of
    /// their window region so it shows through. Changing the region invalidates the uncovered
    /// area, which then repaints once.
    fn clip_edits(&mut self) {
        for (k, h) in [self.commit_edit, self.find.find_edit, self.find.repl_edit, self.srch.find_edit, self.srch.repl_edit, self.srch.glob_edits[0], self.srch.glob_edits[1]].into_iter().enumerate() {
            if !h.is_null() && unsafe { IsWindowVisible(h) } != 0 {
                self.clip_edit(h, k);
            }
        }
    }

    fn clip_edit(&mut self, edit: HWND, k: usize) {
        let mut er = rect(0, 0, 0, 0);
        unsafe {
            GetWindowRect(edit, &mut er);
            MapWindowPoints(null_mut(), self.hwnd, &mut er as *mut RECT as *mut POINT, 2);
        }
        let hits = |o: &RECT| o.left < er.right && er.left < o.right && o.top < er.bottom && er.top < o.bottom;
        let ov = self.overlay_bounds.filter(hits).or(self.tip_bounds.filter(hits));
        let key = ov.map(|o| [er.left, er.top, er.right, er.bottom, o.left, o.top, o.right, o.bottom]);
        if key == self.edit_clip[k] {
            return;
        }
        self.edit_clip[k] = key;
        unsafe {
            match ov {
                Some(o) => {
                    let rgn = CreateRectRgn(0, 0, rw(&er), rh(&er));
                    let cut = CreateRectRgn(o.left - er.left, o.top - er.top, o.right - er.left, o.bottom - er.top);
                    CombineRgn(rgn, rgn, cut, RGN_DIFF);
                    DeleteObject(cut as HGDIOBJ);
                    SetWindowRgn(edit, rgn, 1); // the system owns rgn from here on
                }
                None => {
                    SetWindowRgn(edit, null_mut(), 1);
                }
            }
        }
    }

    pub fn release_buffer(&mut self) {
        unsafe {
            if !self.buf.0.is_null() {
                DeleteObject(self.buf.1 as HGDIOBJ);
                DeleteDC(self.buf.0);
            }
        }
        self.buf = (null_mut(), null_mut(), 0, 0);
    }

    /// Title bar row: app icon, window title, and the minimize / maximize / close buttons.
    /// The editor tabs are painted into it by `paint_main` (`l.main_header` of each group).
    fn paint_titlebar(&mut self, g: &Gfx) {
        let l = self.l;
        let tb = l.titlebar;
        let active = unsafe { GetForegroundWindow() } == self.hwnd;
        let fg = if active { self.t.fg } else { self.t.fg_dim };
        g.fill(&tb, self.t.sidebar);
        g.hline(tb.left, tb.right, tb.bottom - 1, self.t.border);
        let ab = self.s(48);
        // app icon, centered over the activity bar's column
        let sz = self.s(16);
        unsafe {
            if self.title_icon.1 != sz {
                if !self.title_icon.0.is_null() {
                    DestroyIcon(self.title_icon.0);
                }
                let hinst = windows_sys::Win32::System::LibraryLoader::GetModuleHandleW(std::ptr::null());
                self.title_icon = (LoadImageW(hinst, 1 as *const u16, IMAGE_ICON, sz, sz, LR_DEFAULTCOLOR) as HICON, sz);
            }
            if !self.title_icon.0.is_null() {
                DrawIconEx(g.dc, (ab - sz) / 2, (rh(&tb) - sz) / 2, self.title_icon.0, sz, sz, 0, null_mut(), DI_NORMAL);
            }
        }
        // window title in the wider free part: over the side bar (left or right of the tabs)
        let hd = l.editor_header;
        let (hl, hr) = if rw(&hd) > 0 { (hd.left, hd.right) } else { (ab, ab) };
        let left = rect(ab + self.s(2), tb.top, hl - self.s(8), tb.bottom);
        let right = rect(hr + self.s(12), tb.top, l.captions.left - self.s(8), tb.bottom);
        let tr = if rw(&left) >= rw(&right) { left } else { right };
        if rw(&tr) > self.s(40) {
            g.text_in(&tr, &self.window_title(), self.fonts.ui, fg, DT_LINE | DT_END_ELLIPSIS);
        }
        // caption buttons (Segoe Fluent Icons / MDL2 chrome glyphs)
        let maxed = unsafe { IsZoomed(self.hwnd) } != 0;
        let cw = rw(&l.captions) / 3;
        let buttons = [(Hit::CaptionMin, '\u{E921}'), (Hit::CaptionMax, if maxed { '\u{E923}' } else { '\u{E922}' }), (Hit::CaptionClose, '\u{E8BB}')];
        for (k, (hit, glyph)) in buttons.into_iter().enumerate() {
            let r = xywh(l.captions.left + k as i32 * cw, tb.top, cw, rh(&tb) - 1);
            let close = hit == Hit::CaptionClose;
            let hovered = self.hover == hit;
            let mut color = fg;
            if hovered {
                // Windows' own close button red, and a light tint for the others
                g.fill(&r, if close { 0x001C2BC4 } else { crate::theme::blend_colorref(self.t.sidebar, self.t.fg, 0.12) });
                color = if close { 0x00FFFFFF } else { self.t.fg_strong };
            }
            g.icon(&r, glyph, self.fonts.icon_small, color);
            self.hits.push((r, hit));
        }
    }

    /// What `WM_NCHITTEST` returns for a client point: the caption buttons, the title bar's
    /// free space (drags the window, double click maximizes), or the client area.
    pub fn caption_hit(&self, x: i32, y: i32) -> u32 {
        if !contains(&self.l.titlebar, x, y) {
            return HTCLIENT;
        }
        match self.hit_test(x, y) {
            Hit::CaptionMin => HTMINBUTTON,
            Hit::CaptionMax => HTMAXBUTTON,
            Hit::CaptionClose => HTCLOSE,
            Hit::None => HTCAPTION,
            _ => HTCLIENT,
        }
    }

    fn icon_button(&mut self, g: &Gfx, r: RECT, glyph: char, hit: Hit, enabled: bool) {
        if self.hover == hit && enabled {
            g.round_rect(&r, self.s(5), self.t.toolbar_hover, None);
        }
        g.icon(&r, glyph, self.fonts.icon, if enabled { self.t.fg } else { self.t.fg_dim });
        if enabled {
            self.hits.push((r, hit));
        }
    }

    fn text_button(&mut self, g: &Gfx, x: i32, y: i32, h: i32, label: &str, hit: Hit) -> i32 {
        let tw = g.text_w(label, self.fonts.small) + self.s(12);
        let r = xywh(x - tw, y, tw, h);
        if self.hover == hit {
            g.round_rect(&r, self.s(5), self.t.toolbar_hover, None);
        }
        g.text_in(&r, label, self.fonts.small, self.t.fg, DT_LINE | DT_CENTER);
        self.hits.push((r, hit));
        r.left
    }

    fn paint_activity(&mut self, g: &Gfx) {
        let r = self.l.activity;
        g.fill(&r, self.t.sidebar);
        // the border and the active-item stripe sit on the edge facing the side bar
        let right = self.st.sidebar_right;
        g.vline(if right { r.left } else { r.right - 1 }, r.top, r.bottom, self.t.border);
        let inner = if right { rect(r.left + 1, r.top, r.right, r.bottom) } else { rect(r.left, r.top, r.right - 1, r.bottom) };
        // views: Explorer, Search, Source Control. Clicking the shown one hides the side bar, like VS Code.
        let mut item = rect(0, 0, 0, 0);
        for (k, view) in [1u8, 2u8, 0u8].into_iter().enumerate() {
            let it = xywh(inner.left, inner.top + k as i32 * self.s(48), rw(&inner), self.s(48));
            let active = self.st.sidebar_visible && self.st.side_view == view;
            if active {
                let stripe = if right { rect(it.right - self.s(2), it.top, it.right, it.bottom) } else { rect(it.left, it.top, it.left + self.s(2), it.bottom) };
                g.fill(&stripe, self.t.accent);
            }
            let hit = Hit::ActivityView(view);
            let fg = if active || self.hover == hit { self.t.fg_strong } else { self.t.fg_dim };
            if view == 0 {
                draw_branch_icon(g, it.left + rw(&it) / 2, it.top + rh(&it) / 2, self.s(24), fg, self.scale);
                item = it;
            } else if view == 2 {
                g.icon(&it, I_SEARCH, self.fonts.icon_big, fg);
            } else {
                g.icon(&it, '\u{E8C8}', self.fonts.icon_big, fg);
            }
            self.hits.push((it, hit));
        }
        let count = self.repo.as_ref().map(|r| r.status.files.len()).unwrap_or(0);
        if count > 0 || !self.ops.is_empty() {
            let label = if !self.ops.is_empty() { "\u{2026}".to_string() } else if count > 999 { "999+".into() } else { count.to_string() };
            let tw = g.text_w(&label, self.fonts.cap).max(self.s(8));
            let b = xywh(item.right - self.s(10) - tw - self.s(6), item.top + self.s(26), tw + self.s(8), self.s(16));
            g.round_rect(&b, self.s(16), self.t.accent, None);
            g.text_in(&b, &label, self.fonts.cap, self.t.accent_fg, DT_LINE | DT_CENTER);
        }
        let srch = xywh(inner.left, r.top + self.s(144), rw(&inner), self.s(48));
        let hit = Hit::Cmd(Cmd::Palette);
        // KeyboardClassic: the palette runs every command by name, from the keyboard
        g.icon(&srch, '\u{E765}', self.fonts.icon_big, if self.hover == hit { self.t.fg_strong } else { self.t.fg_dim });
        self.hits.push((srch, hit));
        let gear = xywh(inner.left, r.bottom - self.s(48), rw(&inner), self.s(48));
        // coding agents (Claude Code, Codex, Cursor Agent): each starts a new session in an
        // editor tab, or tells how to install the agent when it is missing. They go below the
        // palette button as long as they fit above the theme button.
        for (k, cmd) in [Cmd::ClaudeNew, Cmd::CodexNew, Cmd::CursorNew].into_iter().enumerate() {
            let it = xywh(inner.left, srch.bottom + k as i32 * self.s(48), rw(&inner), self.s(48));
            if it.bottom > gear.top {
                break;
            }
            let hit = Hit::Cmd(cmd);
            let fg = if self.hover == hit { self.t.fg_strong } else { self.t.fg_dim };
            let (cx, cy, size) = (it.left + rw(&it) / 2, it.top + rh(&it) / 2, self.s(24));
            match cmd {
                Cmd::ClaudeNew => draw_claude_icon(g, cx, cy, size, fg, self.scale),
                Cmd::CodexNew => draw_codex_icon(g, cx, cy, size, fg, self.scale),
                _ => draw_cursor_icon(g, cx, cy, size, fg, self.scale),
            }
            self.hits.push((it, hit));
        }
        let hit = Hit::Cmd(Cmd::ToggleTheme);
        g.icon(&gear, '\u{E790}', self.fonts.icon_big, if self.hover == hit { self.t.fg_strong } else { self.t.fg_dim });
        self.hits.push((gear, hit));
    }

    /// Explorer side bar: title, repository header and the folder tree.
    fn paint_explorer(&mut self, g: &Gfx) {
        let l = self.l;
        g.fill(&l.sidebar, self.t.sidebar);
        let edge = if self.st.sidebar_right { l.sidebar.left - 1 } else { l.sidebar.right };
        g.vline(edge, l.sidebar.top, l.sidebar.bottom, self.t.border);
        let bs = self.s(22);
        let y = l.title.top + (rh(&l.title) - bs) / 2;
        let mut x = l.title.right - self.s(8) - bs;
        let folder = self.folder();
        if folder.is_some() {
            for (glyph, c) in [('\u{E70E}', Cmd::ExplorerCollapse), (I_REFRESH, Cmd::Refresh), (I_NEW_FOLDER, Cmd::ExplorerNewFolder), (I_NEW_FILE, Cmd::ExplorerNewFile), (I_SEARCH, Cmd::GotoFile)] {
                self.icon_button(g, xywh(x, y, bs, bs), glyph, Hit::Cmd(c), true);
                x -= bs + self.s(2);
            }
        }
        g.text_in(&rect(l.title.left + self.s(20), l.title.top, x + bs, l.title.bottom), "EXPLORER", self.fonts.cap, self.t.fg, DT_LINE);
        let hh = l.explorer_header;
        self.hits.push((hh, Hit::ExplorerHeader));
        g.icon(&xywh(hh.left + self.s(2), hh.top, self.s(20), rh(&hh)), I_DOWN, self.fonts.icon_small, self.t.fg);
        let name = match &folder {
            Some(f) => f.file_name().map(|n| n.to_string_lossy().to_uppercase()).unwrap_or_else(|| f.display().to_string().to_uppercase()),
            _ => "NO FOLDER OPENED".into(),
        };
        g.text_in(&rect(hh.left + self.s(22), hh.top, hh.right - self.s(8), hh.bottom), &name, self.fonts.bold, self.t.fg, DT_LINE);
        if folder.is_none() {
            let msg = "You have not yet opened a folder.";
            g.text_in(&xywh(l.sidebar.left + self.s(20), hh.bottom + self.s(10), rw(&l.sidebar) - self.s(40), self.s(20)), msg, self.fonts.ui, self.t.fg_dim, DT_LINE);
            let b = xywh(l.sidebar.left + self.s(20), hh.bottom + self.s(40), (rw(&l.sidebar) - self.s(40)).min(self.s(300)), self.s(28));
            let hit = Hit::Welcome(0);
            g.fill(&b, if self.hover == hit { self.t.accent_hover } else { self.t.accent });
            g.text_in(&b, "Open Folder", self.fonts.ui, self.t.accent_fg, DT_LINE | DT_CENTER);
            self.hits.push((b, hit));
            return;
        }
        let r = l.explorer;
        let rh22 = self.s(22);
        let saved = g.clip(&r);
        let scroll = self.scroll[Area::Explorer as usize];
        let first = (scroll / rh22).max(0) as usize;
        let n = (rh(&r) / rh22 + 2) as usize;
        let area_focused = self.main_has_focus() && self.focus == Focus::Explorer;
        let sel = self.ex.sel_index();
        // the file shown in the active tab is highlighted too
        let open_path = self.view_file(&self.view);
        let rows: Vec<(usize, crate::explorer::ERow)> = self.ex.rows.iter().enumerate().skip(first).take(n).map(|(i, r)| (i, r.clone())).collect();
        let m = self.hits.len();
        for (i, row) in rows {
            let y = r.top + i as i32 * rh22 - scroll;
            let rr = rect(r.left, y, r.right, y + rh22);
            let hovered = self.hover == Hit::ExplorerRow(i);
            let selected = self.ex.is_selected(i) || (sel.is_none() && open_path.as_deref() == Some(row.path.as_str()));
            self.row_bg(g, &rr, selected, sel == Some(i), hovered, area_focused);
            if row.dir && self.ex.drop_dir.as_deref() == Some(row.path.as_str()) {
                g.fill(&rr, crate::theme::blend_colorref(self.t.sidebar, self.t.accent, 0.3));
            }
            self.hits.push((rr, Hit::ExplorerRow(i)));
            let x0 = rr.left + self.s(8) + row.depth as i32 * self.s(TREE_INDENT);
            let ignored = self.ex.is_ignored(&row.path);
            let (color, letter) = if row.dir {
                match self.ex.dir_deco.get(&row.path) {
                    Some(k) => (Some(self.kind_color(*k)), Some('\u{2022}')),
                    None => (None, None),
                }
            } else {
                match self.ex.deco.get(&row.path) {
                    Some((k, ch)) => (Some(self.kind_color(*k)), Some(*ch)),
                    None => (None, None),
                }
            };
            // a cut file or folder is dimmed until it is pasted, like VS Code
            let fg = if ignored || self.ex.is_cut(&row.path) { self.t.fg_dim } else { color.unwrap_or(self.t.fg) };
            if row.dir {
                let open = self.ex.open.contains(&row.path);
                g.icon(&xywh(x0, y, self.s(16), rh22), if open { I_DOWN } else { I_RIGHT }, self.fonts.icon_small, self.t.fg);
            } else {
                g.icon(&xywh(x0 + self.s(18), y, self.s(16), rh22), I_DOC, self.fonts.icon_small, self.t.fg_dim);
            }
            let tx = if row.dir { x0 + self.s(20) } else { x0 + self.s(38) };
            let lw = if letter.is_some() { self.s(24) } else { 0 };
            g.text_in(&rect(tx, y, rr.right - self.s(10) - lw, y + rh22), &row.name, self.fonts.ui, fg, DT_LINE);
            if let (Some(ch), Some(c)) = (letter, color) {
                if !ignored {
                    g.text_in(&rect(rr.right - self.s(10) - lw, y, rr.right - self.s(10), y + rh22), &ch.to_string(), self.fonts.ui, c, DT_LINE | DT_CENTER);
                }
            }
        }
        // the folder a dragged row would move into (the whole list for the root)
        if self.ex.drop_dir.as_deref() == Some("") {
            g.frame(&r, self.t.focus);
        }
        self.clip_hits(m, r);
        g.unclip(saved);
        self.draw_scrollbar(g, Area::Explorer);
    }

    fn paint_sidebar(&mut self, g: &Gfx) {
        let l = self.l;
        g.fill(&l.sidebar, self.t.sidebar);
        // border and resize sash on the edge facing the main area
        let edge = if self.st.sidebar_right { l.sidebar.left - 1 } else { l.sidebar.right };
        g.vline(edge, l.sidebar.top, l.sidebar.bottom, self.t.border);
        // title
        g.text_in(&rect(l.title.left + self.s(20), l.title.top, l.title.right - self.s(80), l.title.bottom), "SOURCE CONTROL", self.fonts.cap, self.t.fg, DT_LINE);
        let bs = self.s(22);
        let y = l.title.top + (rh(&l.title) - bs) / 2;
        let mut x = l.title.right - self.s(8) - bs;
        if self.repo.is_some() {
            self.icon_button(g, xywh(x, y, bs, bs), I_MORE, Hit::ActionBtn, true);
            x -= bs + self.s(2);
            self.icon_button(g, xywh(x, y, bs, bs), I_REFRESH, Hit::Cmd(Cmd::Refresh), true);
            x -= bs + self.s(2);
            self.icon_button(g, xywh(x, y, bs, bs), I_CHECK, Hit::Cmd(Cmd::Commit), true);
        } else {
            self.icon_button(g, xywh(x, y, bs, bs), I_MORE, Hit::ActionBtn, true);
        }
        // the Repositories section, above Changes (see `repos.rs`)
        if self.repos_section() {
            let m = self.hits.len();
            self.paint_repos_section(g);
            self.clip_hits(m, rect(l.repos_header.left, l.repos_header.top, l.repos.right, l.repos.bottom.max(l.repos_header.bottom)));
            g.hline(l.changes_header.left, l.changes_header.right, l.changes_header.top, self.t.border);
        }
        // progress bar, at the top of the first section
        if !self.ops.is_empty() || self.refreshing && self.repo.as_ref().map(|r| !r.loaded).unwrap_or(false) {
            let top = if self.repos_section() { l.repos_header.top } else { l.changes_header.top };
            let pw = rw(&l.sidebar) / 5;
            let pos = (self.spin as i32 * self.s(14)) % (rw(&l.sidebar) + pw) - pw;
            g.fill(&rect((l.sidebar.left + pos).max(l.sidebar.left), top, (l.sidebar.left + pos + pw).min(l.sidebar.right), top + self.s(2)), self.t.accent);
        }
        // changes header
        let hh = l.changes_header;
        g.icon(&xywh(hh.left + self.s(2), hh.top, self.s(20), rh(&hh)), I_DOWN, self.fonts.icon_small, self.t.fg);
        let name = self.repo.as_ref().map(|r| format!("CHANGES  \u{2022}  {}", r.name.to_uppercase())).unwrap_or_else(|| "CHANGES".into());
        let tr = rect(hh.left + self.s(22), hh.top, hh.right - self.s(8), hh.bottom);
        // the open folder has other repositories (see `repos.rs`): the header switches to them
        if self.can_switch_repo() {
            let w = (g.text_w(&name, self.fonts.bold) + self.s(24)).min(rw(&tr));
            let hr = rect(tr.left - self.s(2), tr.top + self.s(1), tr.left + w, tr.bottom - self.s(1));
            let hit = Hit::Cmd(Cmd::SwitchRepo);
            if self.hover == hit {
                g.fill(&hr, self.t.hover);
            }
            g.icon(&rect(hr.right - self.s(20), hr.top, hr.right, hr.bottom), I_DOWN, self.fonts.icon_small, self.t.fg_dim);
            self.hits.push((hr, hit));
            g.text_in(&rect(tr.left, tr.top, hr.right - self.s(20), tr.bottom), &name, self.fonts.bold, self.t.fg, DT_LINE | DT_END_ELLIPSIS);
        } else {
            g.text_in(&tr, &name, self.fonts.bold, self.t.fg, DT_LINE);
        }

        if self.repo.is_none() {
            self.paint_welcome(g);
        } else {
            // commit box frame
            let focused = unsafe { GetFocus() } == self.commit_edit;
            g.fill(&l.edit, self.t.input_bg);
            // VS Code's input validation message: a warning strip at the bottom of the box
            if let Some(h) = &self.scm.hint {
                let strip = rect(l.edit.left + self.s(1), l.edit.bottom - self.s(21), l.edit.right - self.s(1), l.edit.bottom - self.s(1));
                g.fill(&strip, crate::theme::blend_colorref(self.t.input_bg, self.t.warning, 0.25));
                g.text_in(&rect(strip.left + self.s(6), strip.top, strip.right - self.s(4), strip.bottom), h, self.fonts.small, self.t.fg, DT_LINE);
            }
            let warn = self.scm.hint.is_some();
            g.frame(&l.edit, if warn { self.t.warning } else if focused { self.t.focus } else { self.t.input_border });
            self.paint_commit_button(g);
            let m = self.hits.len();
            self.paint_changes(g);
            self.clip_hits(m, self.l.changes);
        }
        // graph
        let gh = l.graph_header;
        g.hline(gh.left, gh.right, gh.top, self.t.border);
        self.hits.push((gh, Hit::GraphHeader));
        // Changes / Graph boundary: resizes Changes vs Graph, or (Graph collapsed) the Branches list
        if self.st.graph_open {
            self.hits.push((rect(gh.left, gh.top - self.s(2), gh.right, gh.top + self.s(3)), Hit::Sash(Sash::Graph)));
        } else if self.st.branches_open {
            self.hits.push((rect(gh.left, gh.top - self.s(2), gh.right, gh.top + self.s(3)), Hit::Sash(Sash::Branches)));
        }
        g.icon(&xywh(gh.left + self.s(2), gh.top, self.s(20), rh(&gh)), if self.st.graph_open { I_DOWN } else { I_RIGHT }, self.fonts.icon_small, self.t.fg);
        let mut title_right = gh.right - self.s(150);
        if self.repo.is_some() {
            let bs = self.s(22);
            let mut x = gh.right - self.s(8) - bs;
            let y = gh.top;
            self.icon_button(g, xywh(x, y, bs, bs), I_REFRESH, Hit::Cmd(Cmd::Refresh), true);
            x -= bs;
            self.icon_button(g, xywh(x, y, bs, bs), I_UPLOAD, Hit::Cmd(Cmd::Push), true);
            x -= bs;
            self.icon_button(g, xywh(x, y, bs, bs), I_DOWNLOAD, Hit::Cmd(Cmd::Pull), true);
            x -= bs;
            self.icon_button(g, xywh(x, y, bs, bs), I_CLOUD, Hit::Cmd(Cmd::FetchAll), true);
            x -= bs;
            self.icon_button(g, xywh(x, y, bs, bs), I_SEARCH, Hit::Cmd(Cmd::GraphSearch), true);
            // the branch filter (Auto, All or a picked ref), cut short when it is a long name
            let mut label = self.graph_filter_label();
            if label.chars().count() > 20 {
                label = label.chars().take(19).collect::<String>() + "\u{2026}";
            }
            let mut left = self.text_button(g, x - self.s(2), y + self.s(1), bs - self.s(2), &label, Hit::Cmd(Cmd::GraphPickRefs));
            if self.hist.search.is_some() {
                left = self.text_button(g, left - self.s(2), y + self.s(1), bs - self.s(2), "Clear", Hit::Cmd(Cmd::GraphClearSearch));
            }
            title_right = left - self.s(4);
        }
        // "GRAPH  •  query" while the graph shows search results
        let title = match &self.hist.search {
            Some(q) => format!("GRAPH  \u{2022}  {q}"),
            None => "GRAPH".into(),
        };
        g.text_in(&rect(gh.left + self.s(22), gh.top, title_right, gh.bottom), &title, self.fonts.bold, self.t.fg, DT_LINE | DT_END_ELLIPSIS);
        if self.repo.is_some() && self.st.graph_open {
            let m = self.hits.len();
            self.paint_graph(g);
            self.clip_hits(m, self.l.graph);
        }
        self.paint_branches_section(g);
    }

    /// The Repositories section (VS Code's Source Control Repositories view): the open folder's
    /// repositories with their branch, change count and incoming / outgoing commits; the active
    /// one is selected and a click makes another one active.
    fn paint_repos_section(&mut self, g: &Gfx) {
        let l = self.l;
        let hh = l.repos_header;
        let open = self.st.repos_open;
        self.hits.push((hh, Hit::ReposHeader));
        g.icon(&xywh(hh.left + self.s(2), hh.top, self.s(20), rh(&hh)), if open { I_DOWN } else { I_RIGHT }, self.fonts.icon_small, self.t.fg);
        g.text_in(&rect(hh.left + self.s(22), hh.top, hh.right - self.s(8), hh.bottom), "REPOSITORIES", self.fonts.bold, self.t.fg, DT_LINE);
        if !open || rh(&l.repos) <= 0 {
            return;
        }
        let rh22 = self.s(22);
        let (n, more) = self.repos_rows();
        let cur = self.root();
        let saved = g.clip(&l.repos);
        let mut y = l.repos.top;
        for i in 0..n {
            let Some(r) = self.repos.get(i).cloned() else { break };
            let rr = rect(l.repos.left, y, l.repos.right, y + rh22);
            let active = cur.as_deref().is_some_and(|c| crate::repos::same(c, &r));
            let hit = Hit::RepoRow(i);
            self.row_bg(g, &rr, active, false, self.hover == hit, false);
            g.icon(&xywh(rr.left + self.s(20), y, self.s(16), rh22), I_SC, self.fonts.icon_small, self.t.fg);
            let st = self.repo_stat(&r);
            // right: the change count badge, then incoming / outgoing commits
            let mut right = rr.right - self.s(12);
            if let Some(st) = st.as_ref().filter(|s| !s.error) {
                if st.changes > 0 {
                    let cs = st.changes.to_string();
                    let bw = g.text_w(&cs, self.fonts.cap).max(self.s(6)) + self.s(12);
                    let badge = xywh(right - bw, y + self.s(2), bw, self.s(18));
                    g.round_rect(&badge, self.s(18), self.t.badge_bg, None);
                    g.text_in(&badge, &cs, self.fonts.cap, self.t.badge_fg, DT_LINE | DT_CENTER);
                    right = badge.left - self.s(6);
                }
                if st.ahead + st.behind > 0 {
                    let t = format!("{}\u{2193} {}\u{2191}", st.behind, st.ahead);
                    let w = g.text_w(&t, self.fonts.small);
                    g.text_in(&rect(right - w, y, right, y + rh22), &t, self.fonts.small, self.t.fg_dim, DT_LINE);
                    right -= w + self.s(6);
                }
            }
            // left: the name, then the branch (dimmed)
            let name = r.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| r.display().to_string());
            let tx = rr.left + self.s(40);
            let nw = g.text_w(&name, self.fonts.ui).min((right - tx).max(0));
            g.text_in(&rect(tx, y, tx + nw, y + rh22), &name, self.fonts.ui, self.t.fg, DT_LINE | DT_END_ELLIPSIS);
            let extra = match &st {
                Some(s) if s.error => "unavailable".to_string(),
                Some(s) => s.branch.clone(),
                None => String::new(),
            };
            if !extra.is_empty() && right - (tx + nw + self.s(8)) > self.s(16) {
                g.text_in(&rect(tx + nw + self.s(8), y, right, y + rh22), &extra, self.fonts.small, self.t.fg_dim, DT_LINE | DT_END_ELLIPSIS);
            }
            self.hits.push((rr, hit));
            y += rh22;
        }
        if more {
            let rr = rect(l.repos.left, y, l.repos.right, y + rh22);
            let hit = Hit::RepoMore;
            self.row_bg(g, &rr, false, false, self.hover == hit, false);
            g.icon(&xywh(rr.left + self.s(20), y, self.s(16), rh22), I_MORE, self.fonts.icon_small, self.t.fg_dim);
            let label = format!("All {} Repositories...", self.repos.len());
            g.text_in(&rect(rr.left + self.s(40), y, rr.right - self.s(12), y + rh22), &label, self.fonts.ui, self.t.fg_dim, DT_LINE | DT_END_ELLIPSIS);
            self.hits.push((rr, hit));
        }
        g.unclip(saved);
    }

    fn paint_welcome(&mut self, g: &Gfx) {
        let l = self.l;
        let x = l.sidebar.left + self.s(20);
        let wdt = rw(&l.sidebar) - self.s(40);
        let mut y = l.changes_header.bottom + self.s(12);
        let msg = if self.git_version.is_none() {
            "Git was not found. Install Git for Windows (https://git-scm.com) and restart."
        } else if self.pending_init.is_some() && !self.repos.is_empty() {
            "The folder currently open doesn't have a git repository, but git repositories were found in its subfolders. Choose one to enable source control features powered by Git, or initialize a repository in the folder."
        } else if self.pending_init.is_some() {
            "The folder currently open doesn't have a git repository. You can initialize a repository which will enable source control features powered by Git."
        } else {
            "In order to use Git features, you can open a folder containing a Git repository or clone from a URL."
        };
        let r = xywh(x, y, wdt, self.s(200));
        let th = g.text_height(&r, msg, self.fonts.ui, DT_WORDBREAK | DT_NOPREFIX);
        g.text_in(&xywh(x, y, wdt, th), msg, self.fonts.ui, self.t.fg, DT_WORDBREAK | DT_NOPREFIX);
        y += th + self.s(14);
        let mut buttons: Vec<(&str, u8)> = if self.pending_init.is_some() { vec![("Initialize Repository", 2), ("Open Folder", 0), ("Clone Repository", 1)] } else { vec![("Open Folder", 0), ("Clone Repository", 1)] };
        if self.pending_init.is_some() && !self.repos.is_empty() {
            buttons.insert(0, ("Choose Repository", 3));
        }
        for (label, id) in buttons {
            let b = xywh(x, y, wdt.min(self.s(300)), self.s(28));
            let hit = Hit::Welcome(id);
            g.fill(&b, if self.hover == hit { self.t.accent_hover } else { self.t.accent });
            g.text_in(&b, label, self.fonts.ui, self.t.accent_fg, DT_LINE | DT_CENTER);
            self.hits.push((b, hit));
            y += self.s(36);
        }
        if !self.st.recent.is_empty() {
            y += self.s(8);
            g.text_in(&xywh(x, y, wdt, self.s(20)), "RECENT", self.fonts.bold, self.t.fg_dim, DT_LINE);
            y += self.s(22);
            let recent = self.st.recent.clone();
            for (i, r) in recent.iter().enumerate().take(10) {
                if y + self.s(22) > l.graph_header.top {
                    break;
                }
                let row = xywh(l.sidebar.left, y, rw(&l.sidebar), self.s(22));
                let hit = Hit::Recent(i);
                if self.hover == hit {
                    g.fill(&row, self.t.hover);
                }
                let name = std::path::Path::new(r).file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                g.icon(&xywh(x - self.s(2), y, self.s(18), self.s(22)), I_FOLDER, self.fonts.icon_small, self.t.fg_dim);
                let nw = g.text_w(&name, self.fonts.ui);
                g.text_in(&rect(x + self.s(20), y, row.right - self.s(8), y + self.s(22)), &name, self.fonts.ui, self.t.link, DT_LINE);
                g.text_in(&rect(x + self.s(28) + nw, y, row.right - self.s(8), y + self.s(22)), r, self.fonts.small, self.t.fg_dim, DT_LINE);
                self.hits.push((row, hit));
                y += self.s(22);
            }
        }
    }

    /// Returns (label, tooltip, enabled, kind) for the primary action button.
    pub fn action_button(&self) -> (String, bool, u8) {
        let Some(s) = self.status() else { return ("Commit".into(), false, 0) };
        if self.ops.iter().any(|o| o == "Committing") {
            return ("Committing...".into(), false, 0);
        }
        if s.rebasing {
            return ("\u{2713} Continue".into(), s.count(Group::Merge) == 0, 0);
        }
        if !s.files.is_empty() || s.merging {
            return ("\u{2713} Commit".into(), s.count(Group::Merge) == 0, 0);
        }
        if self.ops.iter().any(|o| o == "Syncing" || o == "Pushing" || o == "Pulling" || o == "Publishing") {
            return ("Syncing Changes...".into(), false, 1);
        }
        // a branch without commits (a new repository) has nothing to publish yet
        if s.branch.is_some() && s.upstream.is_none() && s.head.is_some() {
            return ("\u{2601} Publish Branch".into(), true, 2);
        }
        if s.upstream.is_some() && (s.ahead > 0 || s.behind > 0) {
            let mut t = "Sync Changes".to_string();
            if s.behind > 0 {
                t += &format!(" {}\u{2193}", s.behind);
            }
            if s.ahead > 0 {
                t += &format!(" {}\u{2191}", s.ahead);
            }
            return (t, true, 1);
        }
        ("\u{2713} Commit".into(), false, 0)
    }

    fn paint_commit_button(&mut self, g: &Gfx) {
        let b = self.l.button;
        let (label, enabled, kind) = self.action_button();
        let drop_w = if kind == 0 { self.s(26) } else { 0 };
        let main = rect(b.left, b.top, b.right - drop_w, b.bottom);
        let base = if enabled { self.t.accent } else { crate::theme::blend(0, 0, 0.0) };
        let _ = base;
        let bg = |hot: bool| if hot && enabled { self.t.accent_hover } else { self.t.accent };
        g.fill(&main, bg(self.hover == Hit::CommitBtn));
        let fg = if enabled { self.t.accent_fg } else { crate::theme::blend_colorref(self.t.accent, self.t.accent_fg, 0.45) };
        g.text_in(&main, &label, self.fonts.ui, fg, DT_LINE | DT_CENTER);
        if enabled {
            self.hits.push((main, Hit::CommitBtn));
        }
        if drop_w > 0 {
            let d = rect(b.right - drop_w, b.top, b.right, b.bottom);
            g.fill(&d, bg(self.hover == Hit::CommitDrop));
            g.vline(d.left, d.top + self.s(4), d.bottom - self.s(4), crate::theme::blend_colorref(self.t.accent, 0xFFFFFF, 0.4));
            g.icon(&d, I_DOWN, self.fonts.icon_small, fg);
            if enabled {
                self.hits.push((d, Hit::CommitDrop));
            }
        }
    }

    fn row_bg(&self, g: &Gfx, r: &RECT, selected: bool, focused: bool, hovered: bool, area_focused: bool) {
        if selected {
            g.fill(r, if area_focused { self.t.sel } else { self.t.sel_inactive });
        } else if hovered {
            g.fill(r, self.t.hover);
        }
        if focused && area_focused {
            g.frame(r, self.t.focus);
        }
    }

    fn git_color(&self, f: &git::FileChange) -> u32 {
        self.kind_color(f.kind)
    }

    fn kind_color(&self, k: Kind) -> u32 {
        match k {
            Kind::Modified | Kind::TypeChanged => self.t.git_modified,
            Kind::Added => self.t.git_added,
            Kind::Deleted => self.t.git_deleted,
            Kind::Renamed | Kind::Copied | Kind::Untracked => self.t.git_untracked,
            Kind::Conflict => self.t.git_conflict,
        }
    }

    pub fn main_has_focus(&self) -> bool {
        unsafe { GetFocus() == self.hwnd }
    }

    fn paint_changes(&mut self, g: &Gfx) {
        let r = self.l.changes;
        let rh22 = self.s(22);
        let saved = g.clip(&r);
        let scroll = self.scroll[Area::Changes as usize];
        let first = (scroll / rh22).max(0) as usize;
        let n = (rh(&r) / rh22 + 2) as usize;
        let area_focused = self.main_has_focus() && self.focus == Focus::Changes;
        let rows: Vec<(usize, CRow)> = self.crows.iter().copied().enumerate().skip(first).take(n).collect();
        for (i, row) in rows {
            let y = r.top + i as i32 * rh22 - scroll;
            let rr = rect(r.left, y, r.right, y + rh22);
            match row {
                CRow::Group(gr) => {
                    let hovered = matches!(self.hover, Hit::GroupRow(x) | Hit::GroupAct(x, _) if x == i);
                    self.row_bg(g, &rr, false, self.focus_row == Some(i), hovered, area_focused);
                    let col = self.collapsed[group_id(gr) as usize];
                    g.icon(&xywh(rr.left + self.s(4), y, self.s(16), rh22), if col { I_RIGHT } else { I_DOWN }, self.fonts.icon_small, self.t.fg);
                    g.text_in(&rect(rr.left + self.s(24), y, rr.right - self.s(90), y + rh22), group_label(gr), self.fonts.ui, self.t.fg, DT_LINE);
                    let count = self.status().map(|s| s.count(gr)).unwrap_or(0);
                    let cs = count.to_string();
                    let bw = g.text_w(&cs, self.fonts.cap).max(self.s(6)) + self.s(12);
                    let badge = xywh(rr.right - self.s(12) - bw, y + self.s(2), bw, self.s(18));
                    g.round_rect(&badge, self.s(18), self.t.badge_bg, None);
                    g.text_in(&badge, &cs, self.fonts.cap, self.t.badge_fg, DT_LINE | DT_CENTER);
                    self.hits.push((rr, Hit::GroupRow(i)));
                    if hovered {
                        let acts: Vec<(char, u8)> = match gr {
                            Group::Merge => vec![(I_ADD, 0)],
                            Group::Staged => vec![(I_REMOVE, 1)],
                            Group::Changes | Group::Untracked => vec![(I_UNDO, 2), (I_ADD, 0)],
                        };
                        let mut x = badge.left - self.s(4) - acts.len() as i32 * self.s(22);
                        for (glyph, a) in acts {
                            self.icon_button(g, xywh(x, y + self.s(1), self.s(20), self.s(20)), glyph, Hit::GroupAct(i, a), true);
                            x += self.s(22);
                        }
                    }
                }
                CRow::Dir(di) => {
                    let Some(dr) = self.cdirs.get(di).cloned() else { continue };
                    let hovered = matches!(self.hover, Hit::DirRow(x) | Hit::DirAct(x, _) if x == i);
                    self.row_bg(g, &rr, false, self.focus_row == Some(i), hovered, area_focused);
                    self.hits.push((rr, Hit::DirRow(i)));
                    let x0 = rr.left + self.s(10) + dr.depth as i32 * self.s(TREE_INDENT);
                    let col = self.collapsed_dirs.contains(&(group_id(dr.group), dr.path.clone()));
                    g.icon(&xywh(x0, y, self.s(16), rh22), if col { I_RIGHT } else { I_DOWN }, self.fonts.icon_small, self.t.fg);
                    g.icon(&xywh(x0 + self.s(18), y, self.s(16), rh22), I_FOLDER, self.fonts.icon_small, self.t.fg_dim);
                    let acts: Vec<(char, u8)> = if hovered {
                        match dr.group {
                            Group::Merge => vec![(I_ADD, 0)],
                            Group::Staged => vec![(I_REMOVE, 1)],
                            Group::Changes | Group::Untracked => vec![(I_UNDO, 2), (I_ADD, 0)],
                        }
                    } else {
                        vec![]
                    };
                    let text_right = rr.right - self.s(12) - acts.len() as i32 * self.s(22);
                    g.text_in(&rect(x0 + self.s(40), y, text_right, y + rh22), &dr.label, self.fonts.ui, self.t.fg, DT_LINE);
                    let mut ax = text_right;
                    for (glyph, a) in acts {
                        self.icon_button(g, xywh(ax, y + self.s(1), self.s(20), self.s(20)), glyph, Hit::DirAct(i, a), true);
                        ax += self.s(22);
                    }
                }
                CRow::File(fi) => {
                    let Some(f) = self.file(fi).cloned() else { continue };
                    let selected = self.sel.contains(&(group_id(f.group), f.path.clone()));
                    let hovered = matches!(self.hover, Hit::FileRow(x) | Hit::FileAct(x, _) if x == i);
                    self.row_bg(g, &rr, selected, self.focus_row == Some(i), hovered, area_focused);
                    // registered before the action buttons so the buttons (pushed later) win the hit test
                    self.hits.push((rr, Hit::FileRow(i)));
                    let tree = self.st.tree_view;
                    let depth = if tree { self.crow_depth.get(i).copied().unwrap_or(0) as i32 } else { 0 };
                    // tree rows: chevron column + indent, so names line up under their folder's name
                    let x0 = if tree { rr.left + self.s(28) + depth * self.s(TREE_INDENT) } else { rr.left + self.s(28) };
                    let color = self.git_color(&f);
                    g.icon(&xywh(x0, y, self.s(16), rh22), I_DOC, self.fonts.icon_small, self.t.fg_dim);
                    let name = short_name(&f.path).to_string();
                    // the folder is shown by the tree itself; list view shows it after the name
                    let dir = if tree { String::new() } else { f.path.trim_end_matches('/').rsplit_once('/').map(|(d, _)| d.to_string()).unwrap_or_default() };
                    let nx = x0 + self.s(22);
                    let letter_w = self.s(28);
                    let acts: Vec<(char, u8)> = if hovered || selected {
                        match f.group {
                            Group::Merge => vec![(I_OPEN, 3), (I_ADD, 0)],
                            Group::Staged => vec![(I_OPEN, 3), (I_REMOVE, 1)],
                            Group::Changes | Group::Untracked => vec![(I_OPEN, 3), (I_UNDO, 2), (I_ADD, 0)],
                        }
                    } else {
                        vec![]
                    };
                    let acts_w = acts.len() as i32 * self.s(22);
                    let text_right = rr.right - letter_w - acts_w - self.s(4);
                    let nw = g.text_w(&name, self.fonts.ui);
                    g.text_in(&rect(nx, y, text_right, y + rh22), &name, self.fonts.ui, color, DT_LINE);
                    if f.kind == Kind::Deleted {
                        let sw = nw.min(text_right - nx);
                        g.hline(nx, nx + sw, y + rh22 / 2 + self.s(1), color);
                    }
                    if (!dir.is_empty() || f.orig.is_some()) && nx + nw + self.s(8) < text_right {
                        let d = match &f.orig {
                            Some(o) if dir.is_empty() => format!("\u{2190} {}", short_name(o)),
                            Some(o) => format!("{dir} \u{2190} {}", short_name(o)),
                            None => dir,
                        };
                        g.text_in(&rect(nx + nw + self.s(6), y, text_right, y + rh22), &d, self.fonts.small, self.t.fg_dim, DT_LINE);
                    }
                    let mut ax = text_right + self.s(2);
                    for (glyph, a) in acts {
                        self.icon_button(g, xywh(ax, y + self.s(1), self.s(20), self.s(20)), glyph, Hit::FileAct(i, a), true);
                        ax += self.s(22);
                    }
                    g.text_in(&rect(rr.right - letter_w, y, rr.right - self.s(12), y + rh22), &f.letter().to_string(), self.fonts.small, color, DT_LINE | DT_CENTER);
                }
            }
        }
        g.unclip(saved);
        self.draw_scrollbar(g, Area::Changes);
    }

    /// BRANCHES header (collapsible, resizable) and, when open, the branch list.
    fn paint_branches_section(&mut self, g: &Gfx) {
        let bh = self.l.branches_header;
        g.hline(bh.left, bh.right, bh.top, self.t.border);
        self.hits.push((bh, Hit::BranchesHeader));
        // Graph / Branches boundary resizes the Branches list
        if self.st.branches_open && self.st.graph_open {
            self.hits.push((rect(bh.left, bh.top - self.s(2), bh.right, bh.top + self.s(3)), Hit::Sash(Sash::Branches)));
        }
        let open = self.st.branches_open;
        g.icon(&xywh(bh.left + self.s(2), bh.top, self.s(20), rh(&bh)), if open { I_DOWN } else { I_RIGHT }, self.fonts.icon_small, self.t.fg);
        g.text_in(&rect(bh.left + self.s(22), bh.top, bh.right - self.s(80), bh.bottom), "BRANCHES", self.fonts.bold, self.t.fg, DT_LINE);
        if self.repo.is_none() {
            return;
        }
        let bs = self.s(22);
        let mut x = bh.right - self.s(8) - bs;
        self.icon_button(g, xywh(x, bh.top, bs, bs), I_ADD, Hit::Cmd(Cmd::Branch), true);
        x -= bs;
        self.icon_button(g, xywh(x, bh.top, bs, bs), I_TAG, Hit::Cmd(Cmd::TagCreate), true);
        x -= bs;
        self.icon_button(g, xywh(x, bh.top, bs, bs), I_DELETE, Hit::Cmd(Cmd::DeleteGoneBranches), true);
        if open {
            let m = self.hits.len();
            self.paint_branches(g);
            self.clip_hits(m, self.l.branches);
        }
    }

    fn paint_branches(&mut self, g: &Gfx) {
        let r = self.l.branches;
        if rh(&r) <= 0 {
            return;
        }
        let rh22 = self.s(22);
        let saved = g.clip(&r);
        let scroll = self.scroll[Area::Branches as usize];
        let first = (scroll / rh22).max(0) as usize;
        let n = (rh(&r) / rh22 + 2) as usize;
        let area_focused = self.main_has_focus() && self.focus == Focus::Branches;
        let sel = self.branch_sel_index();
        let cur = self.status().and_then(|s| s.branch.clone());
        let rows: Vec<(usize, BRow)> = self.brows.iter().cloned().enumerate().skip(first).take(n).collect();
        for (i, row) in rows {
            let y = r.top + i as i32 * rh22 - scroll;
            let rr = rect(r.left, y, r.right, y + rh22);
            let hovered = self.hover == Hit::BranchRow(i);
            // a group row shows as selected while it has the focus and no refs are selected
            let selected = match row {
                BRow::Group { .. } => sel == Some(i) && self.branch_multi.is_empty(),
                BRow::Ref(_) => self.branch_row_selected(i),
            };
            self.row_bg(g, &rr, selected, sel == Some(i), hovered, area_focused);
            self.hits.push((rr, Hit::BranchRow(i)));
            match row {
                BRow::Group { key, label, count } => {
                    let col = self.collapsed_bgroups.contains(&key);
                    g.icon(&xywh(rr.left + self.s(4), y, self.s(16), rh22), if col { I_RIGHT } else { I_DOWN }, self.fonts.icon_small, self.t.fg);
                    let ix = rr.left + self.s(22);
                    if key == "local" {
                        draw_branch_icon(g, ix + self.s(8), y + rh22 / 2, self.s(14), self.t.fg_dim, self.scale);
                    } else {
                        g.icon(&xywh(ix, y, self.s(16), rh22), if key == "tags" { I_TAG } else { I_CLOUD }, self.fonts.icon_small, self.t.fg_dim);
                    }
                    let cs = count.to_string();
                    let bw = g.text_w(&cs, self.fonts.cap).max(self.s(6)) + self.s(12);
                    let badge = xywh(rr.right - self.s(12) - bw, y + self.s(2), bw, self.s(18));
                    g.round_rect(&badge, self.s(18), self.t.badge_bg, None);
                    g.text_in(&badge, &cs, self.fonts.cap, self.t.badge_fg, DT_LINE | DT_CENTER);
                    g.text_in(&rect(ix + self.s(22), y, badge.left - self.s(6), y + rh22), &label, self.fonts.ui, self.t.fg, DT_LINE);
                }
                BRow::Ref(ri) => {
                    let Some(rf) = self.repo.as_ref().and_then(|r| r.refs.get(ri)).cloned() else { continue };
                    let is_cur = rf.kind == RefKind::Head && Some(&rf.name) == cur.as_ref();
                    let ix = rr.left + self.s(40);
                    let icol = if is_cur { self.t.ref_color } else { self.t.fg_dim };
                    match rf.kind {
                        RefKind::Head => draw_branch_icon(g, ix + self.s(8), y + rh22 / 2, self.s(14), icol, self.scale),
                        RefKind::Remote => g.icon(&xywh(ix, y, self.s(16), rh22), I_CLOUD, self.fonts.icon_small, icol),
                        RefKind::Tag => g.icon(&xywh(ix, y, self.s(16), rh22), I_TAG, self.fonts.icon_small, icol),
                    }
                    // remote branches are listed under their remote, so drop the "origin/" prefix
                    let label = match rf.kind {
                        RefKind::Remote => {
                            let remotes = self.status().map(|s| s.remotes.clone()).unwrap_or_default();
                            branches::split_remote(&remotes, &rf.name).1
                        }
                        _ => rf.name.clone(),
                    };
                    // right side: check mark for the current branch, tracking state
                    let mut right = rr.right - self.s(12);
                    if is_cur {
                        g.icon(&xywh(right - self.s(16), y, self.s(16), rh22), I_CHECK, self.fonts.icon_small, self.t.fg);
                        right -= self.s(20);
                    }
                    if rf.kind == RefKind::Head {
                        let tl = branches::track_label(&rf.track);
                        if !tl.is_empty() {
                            let tw = g.text_w(&tl, self.fonts.small);
                            g.text_in(&rect(right - tw, y, right, y + rh22), &tl, self.fonts.small, if rf.track == "gone" { self.t.git_deleted } else { self.t.fg }, DT_LINE);
                            right -= tw + self.s(8);
                        }
                    }
                    let tx = ix + self.s(22);
                    let font = if is_cur { self.fonts.bold } else { self.fonts.ui };
                    let nw = g.text_w(&label, font);
                    g.text_in(&rect(tx, y, right, y + rh22), &label, font, self.t.fg, DT_LINE);
                    // description: upstream for local branches, commit subject otherwise
                    let desc = match (&rf.kind, &rf.upstream) {
                        (RefKind::Head, Some(u)) => u.clone(),
                        _ => rf.subject.clone(),
                    };
                    if tx + nw + self.s(8) < right {
                        g.text_in(&rect(tx + nw + self.s(8), y, right, y + rh22), &desc, self.fonts.small, self.t.fg_dim, DT_LINE);
                    }
                }
            }
        }
        g.unclip(saved);
        self.draw_scrollbar(g, Area::Branches);
    }

    fn paint_graph(&mut self, g: &Gfx) {
        let r = self.l.graph;
        let rh22 = self.s(22);
        let saved = g.clip(&r);
        let scroll = self.scroll[Area::Graph as usize];
        let first = (scroll / rh22).max(0) as usize;
        let n = (rh(&r) / rh22 + 2) as usize;
        let area_focused = self.main_has_focus() && self.focus == Focus::Graph;
        let lane_w = self.s(11) as f32;
        let (branch, upstream) = self.status().map(|s| (s.branch.clone(), s.upstream.clone())).unwrap_or((None, None));
        let searching = self.hist.search.is_some();
        if searching && self.commits.is_empty() {
            let msg = if self.log_loading { "Searching..." } else { "No commits found. Press Escape or click Clear to show the graph again." };
            g.text_in(&rect(r.left + self.s(16), r.top, r.right - self.s(8), r.top + rh22), msg, self.fonts.ui, self.t.fg_dim, DT_LINE | DT_END_ELLIPSIS);
        }
        for i in first..(first + n).min(self.commits.len()) {
            let y = r.top + i as i32 * rh22 - scroll;
            let rr = rect(r.left, y, r.right, y + rh22);
            let hovered = self.hover == Hit::GraphRow(i);
            self.row_bg(g, &rr, self.graph_sel == Some(i), false, hovered, area_focused);
            let c = &self.commits[i];
            let shape = graph::shape(&self.graph_rows[i], c);
            let gx = rr.left + self.s(6);
            let bg_now = if self.graph_sel == Some(i) { if area_focused { self.t.sel } else { self.t.sel_inactive } } else if hovered { self.t.hover } else { self.t.sidebar };
            // search results have no lanes
            for seg in shape.segs.iter().filter(|_| !searching) {
                match *seg {
                    Seg::V { x, y0, y1, color } => {
                        let px = gx + (x * lane_w) as i32;
                        g.line(px, y + (y0 * rh22 as f32) as i32, px, y + (y1 * rh22 as f32) as i32, self.t.lane(color), self.s(1).max(1));
                    }
                    Seg::H { x0, x1, y: yy, color } => {
                        let py = y + (yy * rh22 as f32) as i32;
                        g.line(gx + (x0 * lane_w) as i32, py, gx + (x1 * lane_w) as i32, py, self.t.lane(color), self.s(1).max(1));
                    }
                    Seg::C { x0, y0, x1, y1, color } => {
                        let p0 = POINT { x: gx + (x0 * lane_w) as i32, y: y + (y0 * rh22 as f32) as i32 };
                        let p3 = POINT { x: gx + (x1 * lane_w) as i32, y: y + (y1 * rh22 as f32) as i32 };
                        let my = (p0.y + p3.y) / 2;
                        let pts = [p0, POINT { x: p0.x, y: my }, POINT { x: p3.x, y: my }, p3];
                        g.bezier(&pts, self.t.lane(color), self.s(1).max(1));
                    }
                }
            }
            let cx = gx + (shape.circle_x * lane_w) as i32;
            let cy = y + rh22 / 2;
            let col = self.t.lane(shape.circle_color);
            if crate::history::is_synthetic(c) {
                // VS Code draws the Incoming / Outgoing Changes nodes as dashed circles: a ring
                // of dots
                let rad = self.s(5) as f32;
                g.ellipse(cx, cy, self.s(5), bg_now, bg_now, 1);
                for k in 0..8 {
                    let a = k as f32 * std::f32::consts::FRAC_PI_4;
                    g.ellipse(cx + (rad * a.cos()).round() as i32, cy + (rad * a.sin()).round() as i32, self.s(1).max(1), col, col, 1);
                }
            } else if self.graph_rows[i].current {
                g.ellipse(cx, cy, self.s(6), col, bg_now, self.s(2));
                g.ellipse(cx, cy, self.s(2), bg_now, bg_now, 1);
            } else if shape.merge {
                g.ellipse(cx, cy, self.s(5), col, bg_now, self.s(2));
                g.ellipse(cx, cy, self.s(2), col, bg_now, self.s(1));
            } else {
                g.ellipse(cx, cy, self.s(4), col, bg_now, self.s(1));
            }
            let tx = gx + (shape.width as f32 * lane_w) as i32 + self.s(4);
            // badges (right)
            let mut right = rr.right - self.s(10);
            let mut badges: Vec<(String, u32, bool)> = Vec::new();
            for d in &c.refs {
                let is_cur = d.kind == RefKind::Head && Some(&d.name) == branch.as_ref();
                let is_up = d.kind == RefKind::Remote && Some(&d.name) == upstream.as_ref();
                if !(self.st.graph_all || is_cur || is_up || d.kind == RefKind::Tag) {
                    continue;
                }
                let color = if is_cur { self.t.ref_color } else if is_up { self.t.remote_color } else { col };
                let label = match d.kind {
                    RefKind::Tag => d.name.clone(),
                    RefKind::Remote => format!("\u{2601} {}", d.name),
                    RefKind::Head => format!("{}{}", if is_cur { "\u{25CE} " } else { "" }, d.name),
                };
                badges.push((label, color, false));
            }
            for (label, color, _) in badges.iter().rev() {
                let tw = g.text_w(label, self.fonts.cap).min(self.s(120));
                let b = rect(right - tw - self.s(12), y + self.s(3), right, y + rh22 - self.s(3));
                if b.left < tx + self.s(60) {
                    break;
                }
                g.round_rect(&b, self.s(14), *color, None);
                g.text_in(&rect(b.left + self.s(6), b.top, b.right - self.s(5), b.bottom), label, self.fonts.cap, self.t.label_fg, DT_LINE);
                right = b.left - self.s(4);
            }
            let subject = c.subject().to_string();
            let sw = g.text_w(&subject, self.fonts.ui);
            g.text_in(&rect(tx, y, right - self.s(4), y + rh22), &subject, self.fonts.ui, self.t.fg, DT_LINE);
            if tx + sw + self.s(10) < right - self.s(4) {
                g.text_in(&rect(tx + sw + self.s(8), y, right - self.s(4), y + rh22), &c.author, self.fonts.small, self.t.fg_dim, DT_LINE);
            }
            self.hits.push((rr, Hit::GraphRow(i)));
        }
        if self.has_more {
            let i = self.commits.len();
            let y = r.top + i as i32 * rh22 - scroll;
            let rr = rect(r.left, y, r.right, y + rh22);
            if self.hover == Hit::GraphMore {
                g.fill(&rr, self.t.hover);
            }
            g.text_in(&rect(rr.left + self.s(16), y, rr.right, y + rh22), if self.log_loading { "Loading..." } else { "Load More..." }, self.fonts.ui, self.t.link, DT_LINE);
            self.hits.push((rr, Hit::GraphMore));
        }
        g.unclip(saved);
        self.draw_scrollbar(g, Area::Graph);
    }

    // ------------------------------------------------------------- main

    pub(crate) fn paint_main(&mut self, g: &Gfx) {
        let l = self.l;
        g.fill(&l.main, self.t.editor);
        // header: editor tabs on the left, actions of the active view on the right
        let hd = l.main_header;
        g.fill(&hd, self.t.sidebar);
        g.hline(hd.left, hd.right, hd.bottom - 1, self.t.border);
        let actions_left = self.paint_main_actions(g);
        if self.tabs.is_empty() {
            // a view without a tab (e.g. "Not a Git repository") still shows its title
            let (title, _) = crate::tabs::view_title(&self.view);
            if !title.is_empty() {
                g.text_in(&rect(hd.left + self.s(12), hd.top, actions_left - self.s(8), hd.bottom), &title, self.fonts.ui, self.t.fg, DT_LINE);
            }
        } else {
            let strip = rect(hd.left, hd.top, actions_left - self.s(8), hd.bottom);
            let m = self.hits.len();
            self.paint_tabs(g, strip);
            self.clip_hits(m, strip);
        }
        let body = l.main_body;
        let saved = g.clip(&body);
        let m = self.hits.len();
        if self.find_visible() {
            self.find_update();
        }
        // wrapped text has nothing to scroll sideways
        if self.wrapping() {
            self.hscroll = 0;
        }
        match &self.view {
            MainView::Empty => self.paint_watermark(g),
            MainView::Loading(_) => g.text_in(&body, "Loading...", self.fonts.ui, self.t.fg_dim, DT_LINE | DT_CENTER),
            MainView::Message(t, m) => {
                let (t, m) = (t.clone(), m.clone());
                let r = rect(body.left + self.s(40), body.top + self.s(60), body.right - self.s(40), body.bottom);
                g.text_in(&xywh(r.left, r.top, rw(&r), self.s(30)), &t, self.fonts.big, self.t.fg, DT_LINE | DT_CENTER);
                g.text_in(&rect(r.left, r.top + self.s(40), r.right, r.bottom), &m, self.fonts.ui, self.t.fg_dim, DT_WORDBREAK | DT_CENTER | DT_NOPREFIX);
            }
            MainView::Diff(_) => self.paint_diff(g),
            MainView::File(f) if f.ed.editable => self.paint_editor(g),
            MainView::File(_) => self.paint_file(g),
            MainView::Commit(_) => self.paint_commit_view(g),
            MainView::Terminal(id) => {
                if let Some(i) = self.term_index(*id) {
                    self.paint_editor_terminal(g, i);
                }
            }
        }
        self.paint_find(g);
        self.clip_hits(m, body);
        g.unclip(saved);
        self.draw_scrollbar(g, Area::Main);
        self.draw_hscrollbar(g);
    }

    /// Rows partly scrolled out of a list must not catch clicks meant for what is next to it
    /// (header buttons, the commit button, editor tabs): the hit rectangles pushed since `from`
    /// are cut to the list's area.
    pub fn clip_hits(&mut self, from: usize, area: RECT) {
        let mut i = from;
        while i < self.hits.len() {
            let r = &mut self.hits[i].0;
            r.left = r.left.max(area.left);
            r.top = r.top.max(area.top);
            r.right = r.right.min(area.right);
            r.bottom = r.bottom.min(area.bottom);
            if r.left >= r.right || r.top >= r.bottom {
                self.hits.remove(i);
            } else {
                i += 1;
            }
        }
    }

    /// Editor tab strip in `strip`. Tabs shrink when crowded; if they still don't fit, the
    /// leading tabs are scrolled away so the active one stays visible.
    fn paint_tabs(&mut self, g: &Gfx, strip: RECT) {
        let n = self.tabs.len();
        let avail = rw(&strip).max(0);
        let (min_w, max_w) = (self.s(90), self.s(240));
        let titles: Vec<(String, String, bool)> = (0..n)
            .map(|i| {
                let (t, d) = self.tab_title(i);
                (t, d, self.tabs[i].preview)
            })
            .collect();
        let mut widths: Vec<i32> = titles.iter().map(|(t, _, p)| (g.text_w(t, if *p { self.fonts.ui_italic } else { self.fonts.ui }) + self.s(62)).clamp(min_w, max_w)).collect();
        let total: i32 = widths.iter().sum();
        if total > avail && total > 0 {
            for w in widths.iter_mut() {
                *w = (*w as i64 * avail as i64 / total as i64) as i32;
                *w = (*w).max(min_w);
            }
        }
        // first visible tab: where the strip was, scrolled so the active tab fits (unless the
        // wheel scrolled it away from the active tab), and never leaving room after the last
        let max_first = (0..n).find(|&f| widths[f..].iter().sum::<i32>() <= avail).unwrap_or(n.saturating_sub(1));
        let ts = self.tab_scroll;
        let mut first = ts.first.min(max_first);
        if ts.held != Some(self.tab_active) && n > 0 {
            first = first.min(self.tab_active);
            while first < self.tab_active && widths[first..=self.tab_active].iter().sum::<i32>() > avail {
                first += 1;
            }
        }
        self.tab_scroll = TabScroll { first, max_first, held: ts.held.filter(|&h| h == self.tab_active) };
        let saved = g.clip(&strip);
        let main_focused = self.main_has_focus() && (self.focus == Focus::Main || (self.focus == Focus::Terminal && self.term_editor_focus));
        let mut x = strip.left;
        for i in first..n {
            if x >= strip.right {
                break;
            }
            let tr = rect(x, strip.top, x + widths[i], strip.bottom);
            let active = i == self.tab_active;
            let hovered = matches!(self.hover, Hit::Tab(t) | Hit::TabClose(t) if t == i);
            g.fill(&tr, if active { self.t.editor } else if hovered { crate::theme::blend_colorref(self.t.sidebar, self.t.fg, 0.04) } else { self.t.sidebar });
            if active {
                g.hline(tr.left, tr.right, tr.top, if main_focused { self.t.accent } else { crate::theme::blend_colorref(self.t.accent, self.t.sidebar, 0.5) });
            } else {
                g.hline(tr.left, tr.right, tr.bottom - 1, self.t.border);
            }
            g.vline(tr.right - 1, tr.top, tr.bottom, self.t.border);
            self.hits.push((tr, Hit::Tab(i)));
            let (title, _desc, preview) = &titles[i];
            let icon = match self.tab_view(i) {
                MainView::Commit(_) => '\u{E8D4}',
                MainView::Terminal(_) => '\u{E756}',
                _ => I_DOC,
            };
            g.icon(&xywh(tr.left + self.s(8), tr.top, self.s(18), rh(&tr)), icon, self.fonts.icon_small, self.t.fg_dim);
            let fg = if active { self.t.fg_strong } else { self.t.fg_dim };
            let font = if *preview { self.fonts.ui_italic } else { self.fonts.ui };
            g.text_in(&rect(tr.left + self.s(30), tr.top, tr.right - self.s(30), tr.bottom), title, font, fg, DT_LINE);
            // close button: always on the active tab, on hover for the others; a tab with
            // unsaved changes shows a dot instead until the button is hovered
            let dirty = self.tab_dirty(i);
            let pinned = self.tabs[i].pinned;
            if active || hovered || dirty || pinned {
                let cr = xywh(tr.right - self.s(26), tr.top + (rh(&tr) - self.s(20)) / 2, self.s(20), self.s(20));
                let hit = Hit::TabClose(i);
                if self.hover == hit {
                    g.round_rect(&cr, self.s(5), self.t.toolbar_hover, None);
                }
                if dirty && self.hover != hit {
                    g.text_in(&cr, &I_DIRTY.to_string(), self.fonts.ui, fg, DT_LINE | DT_CENTER);
                } else {
                    // a pinned tab shows a pin, which unpins it when clicked
                    g.icon(&cr, if pinned { I_PIN } else { I_CLOSE }, self.fonts.icon_small, fg);
                }
                self.hits.push((cr, hit));
            }
            x = tr.right;
        }
        g.unclip(saved);
    }

    /// Paints the active view's header actions, right aligned; returns their left edge.
    fn paint_main_actions(&mut self, g: &Gfx) -> i32 {
        let hd = self.l.main_header;
        let bs = self.s(24);
        let y = hd.top + (rh(&hd) - bs) / 2;
        let mut x = hd.right - self.s(10) - bs;
        let (is_diff, kind, has_back, has_change) = match &self.view {
            MainView::Diff(d) => (true, Some(d.kind), d.back.is_some(), d.change.is_some()),
            MainView::File(f) => (false, None, false, f.change.is_some()),
            _ => (false, None, false, false),
        };
        // a file with merge conflicts steps through its conflicts like a diff through its changes
        let conflicts = matches!(&self.view, MainView::File(f) if !f.conflicts.is_empty());
        if is_diff || conflicts {
            self.icon_button(g, xywh(x, y, bs, bs), I_DOWN_ARROW, Hit::Cmd(Cmd::NextChange), true);
            x -= bs + self.s(2);
            self.icon_button(g, xywh(x, y, bs, bs), I_UP_ARROW, Hit::Cmd(Cmd::PrevChange), true);
            x -= if is_diff { self.s(4) } else { bs + self.s(2) };
        }
        if is_diff {
            let l1 = if self.st.compact_diff { "Show All" } else { "Collapse" };
            x = self.text_button(g, x, y, bs, l1, Hit::Cmd(Cmd::ToggleCompact)) - self.s(2);
            let l2 = if self.st.inline_diff { "Side by Side" } else { "Inline" };
            x = self.text_button(g, x, y, bs, l2, Hit::Cmd(Cmd::ToggleInline)) - self.s(2) - bs;
        }
        if has_change && !has_back {
            match kind {
                Some(DiffKind::WorkingTree) | Some(DiffKind::Untracked) | None => {
                    self.icon_button(g, xywh(x, y, bs, bs), I_ADD, Hit::DiffBlock(usize::MAX, 0), true);
                    x -= bs + self.s(2);
                    if kind.is_some() {
                        self.icon_button(g, xywh(x, y, bs, bs), I_UNDO, Hit::DiffBlock(usize::MAX, 2), true);
                        x -= bs + self.s(2);
                    }
                }
                Some(DiffKind::Index) => {
                    self.icon_button(g, xywh(x, y, bs, bs), I_REMOVE, Hit::DiffBlock(usize::MAX, 1), true);
                    x -= bs + self.s(2);
                }
                _ => {}
            }
            self.icon_button(g, xywh(x, y, bs, bs), I_OPEN, Hit::DiffBlock(usize::MAX, 3), true);
            x -= bs + self.s(2);
        }
        if has_back {
            self.icon_button(g, xywh(x, y, bs, bs), I_BACK, Hit::DiffBack, true);
            x -= bs + self.s(2);
        }
        x + bs
    }

    fn paint_watermark(&mut self, g: &Gfx) {
        let b = self.l.main_body;
        let cx = b.left + rw(&b) / 2;
        let cy = b.top + rh(&b) / 2 - self.s(80);
        draw_branch_icon(g, cx, cy, self.s(120), crate::theme::blend_colorref(self.t.editor, self.t.fg, 0.08), self.scale * 4.0);
        let lines = [("Show All Commands", "Ctrl+Shift+P"), ("Open Folder", "Ctrl+O"), ("Open Recent", "Ctrl+R"), ("New Window", "Ctrl+Shift+N"), ("Toggle Terminal", "Ctrl+`"), ("Terminal in Editor Area", "Ctrl+Shift+`")];
        let mut y = cy + self.s(100);
        for (label, key) in lines {
            g.text_in(&rect(b.left, y, cx - self.s(10), y + self.s(26)), label, self.fonts.ui, self.t.fg_dim, DT_LINE | DT_RIGHT);
            let kw = g.text_w(key, self.fonts.small) + self.s(10);
            let kr = xywh(cx + self.s(6), y + self.s(3), kw, self.s(20));
            g.round_rect(&kr, self.s(4), crate::theme::blend_colorref(self.t.editor, self.t.fg, 0.08), Some(crate::theme::blend_colorref(self.t.editor, self.t.fg, 0.2)));
            g.text_in(&kr, key, self.fonts.small, self.t.fg_dim, DT_LINE | DT_CENTER);
            y += self.s(30);
        }
    }

    fn paint_diff(&mut self, g: &Gfx) {
        let body = self.l.main_body;
        let lh = self.line_h();
        let scroll = self.scroll[Area::Main as usize];
        let inline = self.st.inline_diff;
        let mw = self.fonts.mono_w;
        let MainView::Diff(d) = &self.view else { return };
        let num_w = self.diff_num_w(d);
        // word wrap: a row is as tall as the most visual rows of its two sides (the field, not
        // `wrap_map()`, so the hits can be added meanwhile)
        let wm = if self.wrap_map().is_some() { self.wrap.as_ref() } else { None };
        let cols = if wm.is_some() { self.wrap_cols() } else { None };
        let first = crate::wrap::row_at(wm, (scroll / lh).max(0) as usize).0;
        let top = body.top + self.s(4);
        let width = rw(&body) - self.s(12);
        let (left_x, right_x, half) = if inline { (body.left, body.left, width) } else { (body.left, body.left + width / 2, width / 2) };
        let sel = d.sel.map(|(a, b)| (a.min(b), a.max(b)));
        // text selected on one side, painted like the editor's selection
        let tsel = d.tsel.filter(|t| t.anchor != t.cur).map(|t| (t.side, t.anchor.min(t.cur), t.anchor.max(t.cur)));
        let sel_bg = if self.focus == Focus::Main { crate::theme::blend_colorref(self.t.editor, self.t.accent, 0.35) } else { crate::theme::blend_colorref(self.t.editor, self.t.fg, 0.12) };
        let hover_block = match self.hover {
            Hit::DiffRow(r) => d.rows.get(r).and_then(|x| x.block),
            Hit::DiffBlock(b, _) if b != usize::MAX => Some(b),
            _ => None,
        };
        let hs = self.hscroll;
        let mut block_btns: Vec<(usize, i32)> = Vec::new();
        for i in first..d.rows.len() {
            let row = &d.rows[i];
            let y = top + crate::wrap::vrow(wm, i) as i32 * lh - scroll;
            if y >= body.bottom {
                break;
            }
            let rows_h = (crate::wrap::vrow(wm, i + 1) - crate::wrap::vrow(wm, i)).max(1) as i32 * lh;
            let full = rect(body.left, y, body.right, y + lh);
            if let Some((a, b)) = row.fold {
                // a collapsed unchanged region, like VS Code's "N hidden lines"
                let hot = self.hover == Hit::DiffFold(i);
                g.fill(&full, crate::theme::blend_colorref(self.t.editor, self.t.info, if hot { 0.16 } else { 0.08 }));
                let t = format!("\u{2195}  {} hidden line{}", b - a, if b - a == 1 { "" } else { "s" });
                g.text_in(&rect(body.left + num_w + self.s(10), y, body.right, y + lh), &t, self.fonts.ui, if hot { self.t.link } else { self.t.fg_dim }, DT_LINE);
                self.hits.push((full, Hit::DiffFold(i)));
                continue;
            }
            if let Some(hi) = row.sep {
                let h = &d.fd.hunks[hi];
                g.fill(&full, crate::theme::blend_colorref(self.t.editor, self.t.info, 0.08));
                let t = format!("@@ -{},{} +{},{} @@ {}", h.old_start, h.old_len, h.new_start, h.new_len, h.section);
                g.text_in(&rect(body.left + self.s(10), y, body.right, y + lh), &t, self.fonts.mono, self.t.fg_dim, DT_LINE);
                self.hits.push((full, Hit::DiffRow(i)));
                continue;
            }
            let selected = sel.map(|(a, b)| i >= a && i <= b).unwrap_or(false);
            let draw_side = |id: Option<(usize, usize)>, x: i32, wdt: i32, right_side: bool| {
                let side = rect(x, y, x + wdt, y + rows_h);
                match id {
                    None => g.fill(&side, self.t.empty_line),
                    Some((hi, li)) => {
                        let line = &d.fd.hunks[hi].lines[li];
                        let (bg, gut, no) = match line.kind {
                            LK::Add => (self.t.ins_line, self.t.ins_text, line.new),
                            LK::Del => (self.t.del_line, self.t.del_text, line.old),
                            _ => (self.t.editor, self.t.editor, if right_side || inline { line.new } else { line.old }),
                        };
                        g.fill(&side, bg);
                        let mut nx = x;
                        if inline {
                            let ow = num_w;
                            let gr = rect(x, y, x + ow * 2, y + rows_h);
                            if gut != self.t.editor {
                                g.fill(&gr, gut);
                            }
                            if line.old > 0 {
                                g.text_in(&rect(x, y, x + ow - self.s(6), y + lh), &line.old.to_string(), self.fonts.mono, self.t.line_no, DT_LINE | DT_RIGHT);
                            }
                            if line.new > 0 {
                                g.text_in(&rect(x + ow, y, x + ow * 2 - self.s(6), y + lh), &line.new.to_string(), self.fonts.mono, self.t.line_no, DT_LINE | DT_RIGHT);
                            }
                            nx += ow * 2;
                        } else {
                            let gr = rect(x, y, x + num_w, y + rows_h);
                            if gut != self.t.editor {
                                g.fill(&gr, gut);
                            }
                            if no > 0 {
                                g.text_in(&rect(x, y, x + num_w - self.s(6), y + lh), &no.to_string(), self.fonts.mono, self.t.line_no, DT_LINE | DT_RIGHT);
                            }
                            nx += num_w;
                        }
                        let marker = match line.kind {
                            LK::Add => "+",
                            LK::Del => "-",
                            _ => " ",
                        };
                        g.text(nx + self.s(2), y + self.s(1), marker, self.fonts.mono, self.t.fg_dim);
                        let t = line.text.trim_end_matches('\r');
                        let sd = if right_side { 1 } else { 0 };
                        // the changed words, in the stronger color of VS Code's
                        // `diffEditor.insertedTextBackground` / `removedTextBackground`
                        let inner = d.inner_changes(i, sd);
                        let text_left = nx + mw + self.s(6);
                        let segs = crate::wrap::segments(t, cols);
                        let cells = if cols.is_some() { crate::editor::display_chars(t, segs.last().map_or(0, |g| g.ve)) } else { Vec::new() };
                        for (k, sg) in segs.iter().enumerate() {
                            let ry = y + k as i32 * lh;
                            if ry >= body.bottom {
                                break;
                            }
                            // each visual row has its own x origin and is cut at its ends
                            let (tx, clip) = if cols.is_some() {
                                let right = if k + 1 == segs.len() { x + wdt } else { (text_left + (sg.ve - sg.vs) as i32 * mw).min(x + wdt) };
                                (text_left - sg.vs as i32 * mw, rect(text_left, ry, right, ry + lh))
                            } else {
                                (text_left - hs, rect(nx + mw + self.s(4), ry, x + wdt, ry + lh))
                            };
                            for &(c0, c1) in &inner {
                                let (c0, c1) = (crate::editor::vcol(t, c0) as i32, crate::editor::vcol(t, c1) as i32);
                                let r = rect((tx + c0 * mw).max(clip.left), ry, (tx + c1 * mw).min(clip.right), ry + lh);
                                if r.right > r.left {
                                    g.fill(&r, gut);
                                }
                            }
                            if let Some((_, a, b)) = tsel.filter(|(ts, a, b)| *ts == sd && i >= a.0 && i <= b.0) {
                                let c0 = if i == a.0 { crate::editor::vcol(t, a.1) } else { 0 } as i32;
                                // the line break of a selected line shows as one extra cell
                                let c1 = if i == b.0 { crate::editor::vcol(t, b.1) as i32 } else { crate::editor::vcol(t, usize::MAX) as i32 + 1 };
                                let r = rect((tx + c0 * mw).max(clip.left), ry, (tx + c1 * mw).min(clip.right), ry + lh);
                                if r.right > r.left {
                                    g.fill(&r, sel_bg);
                                }
                            }
                            if let Some(l) = self.link.filter(|l| l.at == crate::link::At::Diff(sd) && l.line == i) {
                                let (c0, c1) = (crate::editor::vcol(t, l.s) as i32, crate::editor::vcol(t, l.e) as i32);
                                g.hline((tx + c0 * mw).max(clip.left), (tx + c1 * mw).min(clip.right), ry + lh - 2, self.t.fg);
                            }
                            if cols.is_some() {
                                let to = sg.ve.min(cells.len());
                                if sg.vs < to {
                                    g.text_cells(text_left, ry + self.s(1), &cells[sg.vs..to], mw, self.fonts.mono, self.t.fg, &clip);
                                }
                            } else {
                                // on the same one-cell-per-char grid as selection, clicks and links
                                // (a wide CJK glyph or an emoji would otherwise shift the rest)
                                let skip = (hs / mw).max(0) as usize;
                                let cells = crate::editor::display_chars(t, skip + (wdt / mw).max(0) as usize + 2);
                                if skip < cells.len() {
                                    g.text_cells(tx + skip as i32 * mw, ry + self.s(1), &cells[skip..], mw, self.fonts.mono, self.t.fg, &clip);
                                }
                            }
                        }
                    }
                }
            };
            if inline {
                draw_side(row.left, left_x, half, false);
            } else {
                draw_side(row.left, left_x, half, false);
                draw_side(row.right, right_x, width - half, true);
                g.vline(right_x - 1, y, y + rows_h, self.t.border);
            }
            if selected {
                // the lines Stage / Unstage / Revert Selected Lines act on; framed unless text
                // is selected (that shows them already)
                g.fill(&rect(body.left, y, body.left + self.s(3), y + rows_h), self.t.accent);
                if tsel.is_none() {
                    let ov = rect(body.left + self.s(3), y, body.right - self.s(12), y + rows_h);
                    g.frame(&ov, crate::theme::blend_colorref(self.t.editor, self.t.accent, 0.6));
                }
            }
            self.hits.push((rect(body.left, y, body.right - self.s(12), y + rows_h), Hit::DiffRow(i)));
            if let Some(b) = row.block {
                // on the block's first row, or on the top row when that one is scrolled away
                if Some(b) == hover_block && (i == 0 || i == first || d.rows[i - 1].block != Some(b)) {
                    block_btns.push((b, y.max(body.top)));
                }
            }
        }
        // block action buttons (on hover)
        // with whitespace changes hidden the blocks aren't git's, so they can't be staged
        let kind = if d.ws { DiffKind::Commit } else { d.kind };
        for (b, y) in block_btns {
            let acts: Vec<(&str, u8)> = match kind {
                DiffKind::WorkingTree => vec![("Stage Block", 0), ("Revert Block", 2)],
                DiffKind::Untracked => vec![("Stage File", 0)],
                DiffKind::Index => vec![("Unstage Block", 1)],
                DiffKind::Commit => vec![],
            };
            let mut x = body.right - self.s(20);
            for (label, a) in acts.iter().rev() {
                let tw = g.text_w(label, self.fonts.small) + self.s(14);
                let r = rect(x - tw, y + self.s(1), x, y + lh - self.s(1));
                let hit = Hit::DiffBlock(b, *a);
                g.round_rect(&r, self.s(4), if self.hover == hit { self.t.accent_hover } else { self.t.accent }, None);
                g.text_in(&r, label, self.fonts.small, self.t.accent_fg, DT_LINE | DT_CENTER);
                self.hits.push((r, hit));
                x = r.left - self.s(4);
            }
        }
    }

    fn paint_file(&mut self, g: &Gfx) {
        let body = self.l.main_body;
        let lh = self.line_h();
        let scroll = self.scroll[Area::Main as usize];
        let mw = self.fonts.mono_w;
        let MainView::File(f) = &self.view else { return };
        // virtual rows: a conflict action row before each conflict start (`row_kind`)
        let wm = self.wrap_map();
        let cols = if wm.is_some() { self.wrap_cols() } else { None };
        let num_w = (f.lines.len().to_string().len() as i32).max(3) * mw + self.s(16);
        let top = body.top + self.s(4);
        let text_left = body.left + num_w + self.s(4);
        // text selected with the mouse (or Select All), painted like the diff's and the editor's
        let sel = f.sel();
        let sel_bg = if self.focus == Focus::Main { crate::theme::blend_colorref(self.t.editor, self.t.accent, 0.35) } else { crate::theme::blend_colorref(self.t.editor, self.t.fg, 0.12) };
        let link = self.link.filter(|l| l.at == crate::link::At::Editor);
        let mut hits = vec![(rect(body.left, body.top, body.right - self.s(12), body.bottom), Hit::EditorText)];
        let mut k = crate::wrap::row_at(wm, (scroll / lh).max(0) as usize).0;
        while let Some((is_action, li)) = f.row_kind(k) {
            let y = top + crate::wrap::vrow(wm, k) as i32 * lh - scroll;
            k += 1;
            if y >= body.bottom {
                break;
            }
            if is_action {
                let mut x = body.left + num_w + self.s(8);
                for (label, w) in [("Accept Current Change", 0u8), ("Accept Incoming Change", 1), ("Accept Both Changes", 2)] {
                    let tw = g.text_w(label, self.fonts.small);
                    let r = rect(x, y, x + tw, y + lh);
                    let hit = Hit::Conflict(li, w);
                    g.text_in(&r, label, self.fonts.small, if self.hover == hit { self.t.link } else { crate::theme::blend_colorref(self.t.editor, self.t.fg, 0.6) }, DT_LINE);
                    hits.push((r, hit));
                    x += tw + self.s(6);
                    g.text_in(&rect(x, y, x + self.s(10), y + lh), "|", self.fonts.small, self.t.fg_dim, DT_LINE);
                    x += self.s(10);
                }
                continue;
            }
            let line = &f.lines[li];
            let segs = f.segs(li, cols);
            let full = rect(body.left, y, body.right, y + segs.len() as i32 * lh);
            let mut label = None;
            for c in &f.conflicts {
                if li == c.start {
                    g.fill(&full, self.t.merge_current_header);
                    label = Some(" (Current Change)");
                } else if li > c.start && li < c.base.unwrap_or(c.mid) {
                    g.fill(&full, self.t.merge_current);
                } else if li == c.end {
                    g.fill(&full, self.t.merge_incoming_header);
                    label = Some(" (Incoming Change)");
                } else if li > c.mid && li < c.end {
                    g.fill(&full, self.t.merge_incoming);
                }
            }
            g.text_in(&rect(body.left, y, body.left + num_w - self.s(8), y + lh), &(li + 1).to_string(), self.fonts.mono, self.t.line_no, DT_LINE | DT_RIGHT);
            // the selection's visual columns on this line; the line break of a selected line
            // shows as one extra cell, as in the editor
            let sel_cols = sel.filter(|(a, b)| li >= a.0 && li <= b.0).map(|(a, b)| {
                let c0 = if li == a.0 { crate::editor::vcol(line, a.1) } else { 0 };
                let c1 = if li == b.0 { crate::editor::vcol(line, b.1) } else { crate::editor::vcol(line, usize::MAX) + 1 };
                (c0 as i32, c1 as i32)
            });
            let paint_sel = |g: &Gfx, x0: i32, clip: &RECT, ry: i32| {
                if let Some((c0, c1)) = sel_cols {
                    let r = rect((x0 + c0 * mw).max(clip.left), ry, (x0 + c1 * mw).min(clip.right), ry + lh);
                    if r.right > r.left {
                        g.fill(&r, sel_bg);
                    }
                }
            };
            // the link under the pointer while Ctrl is held
            let paint_link = |g: &Gfx, x0: i32, clip: &RECT, ry: i32, from: usize, to: usize| {
                if let Some(l) = link.filter(|l| l.line == li && l.e > from && l.s < to) {
                    let (s, e) = (l.s.max(from), l.e.min(to));
                    g.hline((x0 + crate::editor::vcol(line, s) as i32 * mw).max(clip.left), (x0 + crate::editor::vcol(line, e) as i32 * mw).min(clip.right), ry + lh - 2, self.t.fg);
                }
            };
            if cols.is_none() {
                let clip = rect(body.left + num_w, y, body.right - self.s(12), y + lh);
                let x0 = text_left - self.hscroll;
                self.paint_find_line(g, li, line, y, x0, &clip, false);
                paint_sel(g, x0, &clip, y);
                self.paint_find_line(g, li, line, y, x0, &clip, true);
                // one cell per char, like the find highlights and clicks
                let skip = (self.hscroll / mw).max(0) as usize;
                let cells = crate::editor::display_chars(line, skip + (rw(&clip) / mw).max(0) as usize + 2);
                if skip < cells.len() {
                    g.text_cells(x0 + skip as i32 * mw, y + self.s(1), &cells[skip..], mw, self.fonts.mono, self.t.fg, &clip);
                }
                paint_link(g, x0, &clip, y, 0, usize::MAX);
                if let Some(lbl) = label {
                    g.text(x0 + crate::editor::vcol(line, usize::MAX) as i32 * mw, y + self.s(1), lbl, self.fonts.mono, self.t.fg_dim);
                }
                continue;
            }
            // wrapped: each visual row from the left (a continuation row from the line's
            // indentation), cut at its ends; only the cells of the rows in view are made
            let last_vis = (((body.bottom - y) / lh).max(0) as usize).min(segs.len() - 1);
            let first_vis = (((body.top - y) / lh).max(0) as usize).min(last_vis);
            let g0 = segs[first_vis];
            let (cells, _) = crate::editor::display_range(line, (g0.s, g0.vs, g0.b), g0.vs, segs[last_vis].ve);
            for (j, sg) in segs.iter().enumerate().take(last_vis + 1).skip(first_vis) {
                let ry = y + j as i32 * lh;
                if ry + lh <= body.top {
                    continue;
                }
                let left = text_left + sg.x as i32 * mw;
                let right = if j + 1 == segs.len() { body.right - self.s(12) } else { left + (sg.ve - sg.vs) as i32 * mw };
                let clip = rect(left, ry, right.min(body.right - self.s(12)), ry + lh);
                let x0 = left - sg.vs as i32 * mw;
                self.paint_find_row(g, li, line, ry, x0, &clip, false, (sg.s, sg.vs, sg.b));
                paint_sel(g, x0, &clip, ry);
                self.paint_find_row(g, li, line, ry, x0, &clip, true, (sg.s, sg.vs, sg.b));
                let (a, b) = (sg.vs - g0.vs, (sg.ve - g0.vs).min(cells.len()));
                if a < b {
                    g.text_cells(left, ry + self.s(1), &cells[a..b], mw, self.fonts.mono, self.t.fg, &clip);
                }
                paint_link(g, x0, &clip, ry, sg.s, if j + 1 == segs.len() { usize::MAX } else { sg.e });
                if j + 1 == segs.len() {
                    if let Some(lbl) = label {
                        g.text(left + (sg.ve - sg.vs) as i32 * mw, ry + self.s(1), lbl, self.fonts.mono, self.t.fg_dim);
                    }
                }
            }
        }
        self.hits.extend(hits);
    }

    pub fn commit_header_h(&self, c: &CommitView) -> i32 {
        let body_lines = c.commit.message.lines().skip(1).filter(|l| !l.trim().is_empty()).count().min(12) as i32;
        self.s(36) + self.s(24) + body_lines * self.s(18) + self.s(16) + self.s(30)
    }

    fn paint_commit_view(&mut self, g: &Gfx) {
        let body = self.l.main_body;
        let scroll = self.scroll[Area::Main as usize];
        let rh22 = self.s(22);
        let MainView::Commit(cv) = &self.view else { return };
        let hh = self.commit_header_h(cv);
        let x = body.left + self.s(24);
        let mut y = body.top + self.s(12) - scroll;
        g.text_in(&rect(x, y, body.right - self.s(24), y + self.s(30)), cv.commit.subject(), self.fonts.big, self.t.fg_strong, DT_LINE);
        y += self.s(36);
        let meta = match &cv.compare {
            Some(c) => c.desc.clone(),
            None => format!("{} <{}>  \u{2022}  {} ({})  \u{2022}  {}", cv.commit.author, cv.commit.email, win::fmt_age(cv.commit.date), win::fmt_date(cv.commit.date), &cv.commit.hash),
        };
        g.text_in(&rect(x, y, body.right - self.s(24), y + self.s(20)), &meta, self.fonts.small, self.t.fg_dim, DT_LINE);
        y += self.s(24);
        for l in cv.commit.message.lines().skip(1).filter(|l| !l.trim().is_empty()).take(12) {
            g.text_in(&rect(x, y, body.right - self.s(24), y + self.s(18)), l, self.fonts.ui, self.t.fg, DT_LINE);
            y += self.s(18);
        }
        y += self.s(16);
        g.text_in(&rect(x, y, body.right, y + self.s(22)), &format!("{} CHANGED FILE{}", cv.files.len(), if cv.files.len() == 1 { "" } else { "S" }), self.fonts.bold, self.t.fg_dim, DT_LINE);
        let list_top = body.top + self.s(12) + hh - scroll;
        let mut hits = Vec::new();
        for (i, f) in cv.files.iter().enumerate() {
            let y = list_top + i as i32 * rh22;
            if y + rh22 < body.top || y > body.bottom {
                continue;
            }
            let rr = rect(body.left + self.s(12), y, body.right - self.s(12), y + rh22);
            let hit = Hit::CommitFile(i);
            if self.hover == hit {
                g.fill(&rr, self.t.hover);
            } else if cv.sel == Some(i) {
                g.fill(&rr, self.t.sel_inactive);
            }
            let color = self.git_color(f);
            g.icon(&xywh(rr.left + self.s(8), y, self.s(16), rh22), I_DOC, self.fonts.icon_small, self.t.fg_dim);
            let name = short_name(&f.path);
            let nw = g.text_w(name, self.fonts.ui);
            g.text_in(&rect(rr.left + self.s(30), y, rr.right - self.s(30), y + rh22), name, self.fonts.ui, color, DT_LINE);
            let dir = match (&f.orig, f.path.rsplit_once('/')) {
                (Some(o), _) => format!("\u{2190} {o}"),
                (None, Some((d, _))) => d.to_string(),
                _ => String::new(),
            };
            g.text_in(&rect(rr.left + self.s(36) + nw, y, rr.right - self.s(30), y + rh22), &dir, self.fonts.small, self.t.fg_dim, DT_LINE);
            g.text_in(&rect(rr.right - self.s(28), y, rr.right - self.s(8), y + rh22), &f.letter().to_string(), self.fonts.small, color, DT_LINE | DT_CENTER);
            hits.push((rr, hit));
        }
        self.hits.extend(hits);
    }

    // ------------------------------------------------------------- output

    fn paint_output(&mut self, g: &Gfx) {
        let o = self.l.output;
        g.fill(&o, self.t.sidebar);
        g.hline(o.left, o.right, o.top, self.t.border);
        let mode = self.panel_mode();
        if matches!(mode, PanelMode::Normal | PanelMode::FullWidth) {
            self.hits.push((rect(o.left, o.top - self.s(2), o.right, o.top + self.s(3)), Hit::Sash(Sash::Output)));
        }
        let term_tab = self.st.panel_terminal;
        // tabs
        let mut x = o.left + self.s(12);
        for (i, label) in ["OUTPUT", "TERMINAL"].iter().enumerate() {
            let tw = g.text_w(label, self.fonts.cap);
            let tr = rect(x, o.top + self.s(4), x + tw + self.s(16), o.top + self.s(31));
            let active = (i == 1) == term_tab;
            let hit = Hit::PanelTab(i as u8);
            g.text_in(&tr, label, self.fonts.cap, if active || self.hover == hit { self.t.fg } else { self.t.fg_dim }, DT_LINE | DT_CENTER);
            if active {
                g.hline(tr.left + self.s(8), tr.right - self.s(8), o.top + self.s(28), self.t.accent);
            }
            self.hits.push((tr, hit));
            x = tr.right + self.s(4);
        }
        let bs = self.s(22);
        let y = o.top + (self.s(35) - bs) / 2;
        let mut rx = o.right - self.s(10) - bs;
        self.icon_button(g, xywh(rx, y, bs, bs), I_CLOSE, Hit::Cmd(if term_tab { Cmd::ToggleTerminal } else { Cmd::ToggleOutput }), true);
        rx -= bs + self.s(2);
        // maximize / restore (FullScreen / BackToWindow glyphs) and the size mode menu
        self.icon_button(g, xywh(rx, y, bs, bs), if mode == PanelMode::Normal { '\u{E740}' } else { '\u{E73F}' }, Hit::Cmd(Cmd::TogglePanelMax), true);
        rx -= bs + self.s(2);
        self.icon_button(g, xywh(rx, y, bs, bs), I_MORE, Hit::PanelMenu, true);
        rx -= bs + self.s(2);
        if term_tab {
            self.icon_button(g, xywh(rx, y, bs, bs), '\u{E74D}', Hit::TermKillPanel, true);
            rx -= bs + self.s(2);
            self.icon_button(g, xywh(rx, y, bs, bs), I_ADD, Hit::Cmd(Cmd::NewTerminal), true);
            rx -= self.s(4);
            let name = match self.panel_term() {
                Some(i) => self.term_display_name(i),
                None => "Terminal".into(),
            };
            let name = format!("{} \u{25BE}", name.chars().take(60).collect::<String>());
            // never over the OUTPUT / TERMINAL tabs of a narrow panel
            let tw = (g.text_w(&name, self.fonts.small) + self.s(14)).min(rw(&o) / 2).min(rx - x);
            if tw >= self.s(40) {
                let r = rect(rx - tw, y, rx, y + bs);
                if self.hover == Hit::TermShellMenu {
                    g.round_rect(&r, self.s(5), self.t.toolbar_hover, None);
                }
                g.text_in(&rect(r.left + self.s(6), r.top, r.right - self.s(6), r.bottom), &name, self.fonts.small, self.t.fg, DT_LINE);
                self.hits.push((r, Hit::TermShellMenu));
            }
            self.paint_terminal(g);
            return;
        }
        self.icon_button(g, xywh(rx, y, bs, bs), '\u{E894}', Hit::Cmd(Cmd::ClearOutput), true);
        let body = self.l.output_body;
        let lh = self.fonts.mono_small_h;
        // new lines scroll to the end (counted, since the length stops growing once the log is full)
        // ... but only when the view was at the end, like VS Code (reading further up stays put)
        let total = git::log_total();
        if total != self.output_seen {
            let new = (total - self.output_seen) as i32;
            let at_end = self.output_seen == 0 || self.scroll[Area::Output as usize] + rh(&body) >= self.content_h(Area::Output) - new.saturating_mul(lh) - lh;
            self.output_seen = total;
            if at_end {
                self.scroll[Area::Output as usize] = i32::MAX;
                self.clamp_scroll(Area::Output);
            }
        }
        let scroll = self.scroll[Area::Output as usize];
        let saved = g.clip(&body);
        let first = (scroll / lh).max(0) as usize;
        for (k, line) in git::log_lines(first, (rh(&body) / lh + 2) as usize).iter().enumerate() {
            let y = body.top + (first + k) as i32 * lh - scroll;
            let is_err = !line.contains(" > git ");
            let ws = win::w(line);
            g.text_clip(body.left + self.s(20), y, &ws, self.fonts.mono_small, if is_err { self.t.fg_dim } else { self.t.fg }, &body);
            if let Some(l) = self.link.filter(|l| l.at == crate::link::At::Output && l.line == first + k) {
                let (x0, mw) = (body.left + self.s(20), self.fonts.mono_small_w);
                g.hline(x0 + l.s as i32 * mw, x0 + l.e as i32 * mw, y + self.s(14), self.t.fg);
            }
        }
        g.unclip(saved);
        self.draw_scrollbar(g, Area::Output);
    }

    // ------------------------------------------------------------- status bar

    fn paint_status(&mut self, g: &Gfx) {
        let r = self.l.status;
        g.fill(&r, self.t.sidebar);
        g.hline(r.left, r.right, r.top, self.t.border);
        let remote = rect(r.left, r.top + 1, r.left + self.s(36), r.bottom);
        g.fill(&remote, self.t.accent);
        g.icon(&remote, '\u{E8AB}', self.fonts.icon_small, self.t.accent_fg);
        let mut x = remote.right + self.s(6);
        let item = |app: &mut App, g: &Gfx, x: &mut i32, text: &str, hit: Option<Hit>| {
            let tw = g.text_w(text, app.fonts.small) + app.s(10);
            let rr = rect(*x, r.top + 1, *x + tw, r.bottom);
            if let Some(h) = hit {
                if app.hover == h {
                    g.fill(&rr, app.t.toolbar_hover);
                }
                app.hits.push((rr, h));
            }
            g.text_in(&rr, text, app.fonts.small, app.t.fg, DT_LINE | DT_CENTER);
            *x += tw;
        };
        // labels first (no copy of the status, which holds every changed file, on each paint)
        let mut left: Vec<(String, Option<Hit>)> = Vec::new();
        if let Some(s) = self.status() {
            let has = |gr: Group| s.files.iter().any(|f| f.group == gr);
            let dirty = if has(Group::Changes) || has(Group::Untracked) { "*" } else { "" };
            let staged = if has(Group::Staged) { "+" } else { "" };
            let conflict = if has(Group::Merge) { "!" } else { "" };
            let head = match &s.branch {
                Some(b) => b.clone(),
                None => s.head.as_deref().map(|h| h[..h.len().min(8)].to_string()).unwrap_or_else(|| "(no commits)".into()),
            };
            left.push((format!("\u{2387} {head}{dirty}{staged}{conflict}"), Some(Hit::StatusBranch)));
            if s.upstream.is_some() {
                let spin = if self.ops.iter().any(|o| o == "Syncing" || o == "Pushing" || o == "Pulling" || o == "Fetching") { ["\u{25D0}", "\u{25D3}", "\u{25D1}", "\u{25D2}"][(self.spin % 4) as usize] } else { "\u{21BB}" };
                left.push((format!("{spin} {}\u{2193} {}\u{2191}", s.behind, s.ahead), Some(Hit::StatusSync)));
            } else if s.branch.is_some() && s.head.is_some() {
                left.push(("\u{2601} Publish".into(), Some(Hit::Cmd(Cmd::Publish))));
            }
            if let Some((what, _)) = crate::app::op_in_progress(s) {
                // abort_op confirms first and picks the right `git <op> --abort`
                left.push((format!("\u{26A0} {what} in progress"), Some(Hit::Cmd(Cmd::MergeAbort))));
            }
            if let Some(r) = &self.repo {
                if !r.stashes.is_empty() {
                    left.push((format!("\u{2630} {} stash{}", r.stashes.len(), if r.stashes.len() == 1 { "" } else { "es" }), Some(Hit::Cmd(Cmd::StashView))));
                }
            }
        }
        for (label, hit) in left {
            item(self, g, &mut x, &label, hit);
        }
        if !self.ops.is_empty() {
            let dots = ".".repeat((self.spin % 4) as usize);
            let t = format!("{}{}", self.ops.last().unwrap(), dots);
            item(self, g, &mut x, &t, None);
        }
        // right side
        let mut rx = r.right - self.s(8);
        let version = format!("DevDeck {}", env!("CARGO_PKG_VERSION"));
        let mut right_items: Vec<(String, Hit)> = vec![(version, Hit::Cmd(Cmd::About)), ("Output".into(), Hit::Cmd(Cmd::ToggleOutput)), (if self.t.dark { "\u{263D} Dark".into() } else { "\u{2600} Light".into() }, Hit::Cmd(Cmd::ToggleTheme))];
        if let MainView::File(f) = &self.view {
            if f.ed.editable {
                let (l, c) = f.ed.cur;
                let col = crate::editor::vcol(&f.lines[l.min(f.lines.len() - 1)], c) + 1;
                let pos = match f.sel() {
                    Some((a, b)) => format!("Ln {}, Col {} ({} selected)", l + 1, col, crate::editor::range_len(&f.lines, a, b)),
                    None => format!("Ln {}, Col {}", l + 1, col),
                };
                right_items.push((if f.ed.crlf { "CRLF" } else { "LF" }.into(), Hit::Cmd(Cmd::ChangeEol)));
                right_items.push((f.ed.enc.label().into(), Hit::Cmd(Cmd::ChangeEncoding)));
                right_items.push((pos, Hit::None));
                if self.overtype {
                    right_items.push(("OVR".into(), Hit::Cmd(Cmd::ToggleOvertype)));
                }
            } else if f.change.is_none() {
                // a file that didn't decode cleanly can be reopened with another encoding
                if f.conflicts.is_empty() {
                    right_items.push((f.ed.enc.label().into(), Hit::Cmd(Cmd::ChangeEncoding)));
                }
                right_items.push(("Read-only".into(), Hit::None));
            }
            // a read-only view's selection (made with the mouse or Select All)
            if let (false, Some((a, b))) = (f.ed.editable, f.sel()) {
                right_items.push((format!("{} selected", crate::editor::range_len(&f.lines, a, b)), Hit::None));
            }
        }
        for (text, hit) in right_items {
            let tw = g.text_w(&text, self.fonts.small) + self.s(12);
            let rr = rect(rx - tw, r.top + 1, rx, r.bottom);
            if hit != Hit::None && self.hover == hit {
                g.fill(&rr, self.t.toolbar_hover);
            }
            g.text_in(&rr, &text, self.fonts.small, self.t.fg, DT_LINE | DT_CENTER);
            if hit != Hit::None {
                self.hits.push((rr, hit));
            }
            rx = rr.left;
        }
        if let Some(rp) = &self.repo {
            let p = rp.root.display().to_string();
            g.text_in(&rect(x + self.s(20), r.top + 1, rx - self.s(10), r.bottom), &p, self.fonts.small, self.t.fg_dim, DT_LINE | DT_RIGHT | DT_PATH_ELLIPSIS);
        }
    }

    // ------------------------------------------------------------- toasts

    fn paint_toasts(&mut self, g: &Gfx) {
        let c = self.client();
        let mut y = self.l.status.top - self.s(10);
        let toasts: Vec<Toast> = self.toasts.clone();
        for (i, t) in toasts.iter().enumerate().rev() {
            let interactive = t.code.is_some() || t.link.is_some() || !t.actions.is_empty();
            let w = self.s(if interactive { 480 } else { 420 }).min(rw(&c) - self.s(20));
            let x = rw(&c) - w - self.s(10);
            // content column: right of the kind icon, left of the close button
            let (cl, cr) = (x + self.s(36), x + w - self.s(36));
            let th = g.text_height(&rect(cl, 0, cr, 1000), &t.message, self.fonts.ui, DT_WORDBREAK | DT_NOPREFIX).max(self.s(20));
            let code_h = self.fonts.mono_h + self.s(12);
            let link_h = self.s(18);
            // buttons: "Open Git Log" for errors, else the toast's actions
            let buttons: Vec<(String, Hit)> = if t.kind == ToastKind::Error {
                vec![("Open Git Log".into(), Hit::ToastOutput)]
            } else {
                t.actions
                    .iter()
                    .enumerate()
                    .map(|(k, a)| {
                        let done = matches!(&a.act, ToastAct::Copy(s) if t.copied.as_ref() == Some(s));
                        (if done { "Copied".into() } else { a.label.clone() }, Hit::ToastAct(i, k as u8))
                    })
                    .collect()
            };
            let mut hgt = self.s(11) + th + self.s(11);
            if t.code.is_some() {
                hgt += self.s(8) + code_h;
            }
            if t.link.is_some() {
                hgt += self.s(6) + link_h;
            }
            if !buttons.is_empty() {
                hgt += self.s(26);
            }
            let box_ = rect(x, y - hgt, x + w, y);
            g.round_rect(&box_, self.s(6), self.t.widget_bg, Some(self.t.widget_border));
            self.hits.push((box_, Hit::ToastBody(i)));
            let (glyph, color) = match t.kind {
                ToastKind::Info => (I_INFO, self.t.info),
                ToastKind::Warning => (I_WARN, self.t.warning),
                ToastKind::Error => (I_ERROR, self.t.error),
            };
            g.icon(&xywh(x + self.s(8), box_.top + self.s(10), self.s(20), self.s(20)), glyph, self.fonts.icon, color);
            let mut cy = box_.top + self.s(11);
            g.text_in(&rect(cl, cy, cr, cy + th), &t.message, self.fonts.ui, self.t.fg, DT_WORDBREAK | DT_NOPREFIX);
            cy += th;
            self.icon_button(g, xywh(x + w - self.s(30), box_.top + self.s(8), self.s(22), self.s(22)), I_CLOSE, Hit::ToastClose(i), true);
            // the command, in a box that copies it when clicked
            if let Some(code) = &t.code {
                cy += self.s(8);
                let b = rect(cl, cy, x + w - self.s(10), cy + code_h);
                let hot = self.hover == Hit::ToastCode(i);
                g.round_rect(&b, self.s(4), self.t.input_bg, Some(if hot { self.t.focus } else { self.t.input_border }));
                let copied = t.copied.as_ref() == Some(code);
                let ir = xywh(b.right - self.s(26), b.top + (code_h - self.s(20)) / 2, self.s(20), self.s(20));
                g.icon(&ir, if copied { I_CHECK } else { I_COPY }, self.fonts.icon, if hot || copied { self.t.fg } else { self.t.fg_dim });
                g.text_in(&rect(b.left + self.s(8), b.top, ir.left - self.s(4), b.bottom), code, self.fonts.mono, self.t.fg_strong, DT_LINE | DT_END_ELLIPSIS);
                self.hits.push((b, Hit::ToastCode(i)));
                cy = b.bottom;
            }
            // the download page, as a link
            if let Some(url) = &t.link {
                cy += self.s(6);
                let lr = rect(cl, cy, x + w - self.s(10), cy + link_h);
                let prefix = if t.code.is_some() { "Or download it from " } else { "" };
                let pw = g.text_w(prefix, self.fonts.small);
                g.text_in(&lr, prefix, self.fonts.small, self.t.fg_dim, DT_LINE);
                let uw = g.text_w(url, self.fonts.small).min(rw(&lr) - pw);
                let ur = rect(lr.left + pw, lr.top, lr.left + pw + uw, lr.bottom);
                g.text_in(&ur, url, self.fonts.small, self.t.link, DT_LINE | DT_END_ELLIPSIS);
                if self.hover == Hit::ToastLink(i) {
                    g.hline(ur.left, ur.right, (ur.top + ur.bottom) / 2 + self.s(7), self.t.link);
                }
                self.hits.push((ur, Hit::ToastLink(i)));
            }
            // buttons, right-aligned in order; the first action is the primary one
            let mut bx = x + w - self.s(10);
            let by = box_.bottom - self.s(30);
            let primary = t.kind != ToastKind::Error;
            for (k, (lbl, hit)) in buttons.iter().enumerate().rev() {
                let tw = g.text_w(lbl, self.fonts.small) + self.s(16);
                let b = rect(bx - tw, by, bx, by + self.s(22));
                let hot = self.hover == *hit;
                if primary && k == 0 {
                    g.round_rect(&b, self.s(3), if hot { self.t.accent_hover } else { self.t.accent }, None);
                    g.text_in(&b, lbl, self.fonts.small, self.t.accent_fg, DT_LINE | DT_CENTER);
                } else {
                    g.round_rect(&b, self.s(3), if hot { self.t.button2_hover } else { self.t.button2 }, None);
                    g.text_in(&b, lbl, self.fonts.small, self.t.fg, DT_LINE | DT_CENTER);
                }
                self.hits.push((b, *hit));
                bx = b.left - self.s(6);
            }
            y = box_.top - self.s(8);
        }
    }

    /// Runs action `k` of toast `i`.
    fn toast_action(&mut self, i: usize, k: usize) {
        let Some(act) = self.toasts.get(i).and_then(|t| t.actions.get(k)).map(|a| a.act.clone()) else { return };
        match act {
            ToastAct::Copy(s) => self.toast_copy(i, s),
            ToastAct::Open(url) => win::shell_open(&url),
            ToastAct::Run(shell) => {
                self.toasts.remove(i);
                self.hover_stale = true;
                self.new_terminal(Some(shell));
            }
        }
    }

    /// Copies `s` from toast `i` and shows that it did.
    fn toast_copy(&mut self, i: usize, s: String) {
        win::set_clipboard(self.hwnd, &s);
        if let Some(t) = self.toasts.get_mut(i) {
            t.copied = Some(s);
        }
    }

    // ------------------------------------------------------------- overlay

    /// Draws `text` at `x` (centered in the row `y`..`y + h`, cut with an ellipsis at `right`)
    /// with the chars at `hl` (sorted char indices) in the match color and `fonts.1`; returns
    /// where the text ends.
    fn draw_highlighted(&self, g: &Gfx, x: i32, y: i32, h: i32, right: i32, text: &str, hl: &[usize], fonts: (HFONT, HFONT), color: u32) -> i32 {
        if hl.is_empty() {
            g.text_in(&rect(x, y, right, y + h), text, fonts.0, color, DT_LINE);
            return (x + g.text_w(text, fonts.0)).min(right);
        }
        // runs of matched / unmatched chars
        let mut runs: Vec<(usize, usize, bool)> = Vec::new();
        let mut k = 0;
        for (ci, (bi, _)) in text.char_indices().enumerate() {
            let on = hl.get(k) == Some(&ci);
            if on {
                k += 1;
            }
            match runs.last_mut() {
                Some(r) if r.2 == on => {}
                _ => {
                    if let Some(r) = runs.last_mut() {
                        r.1 = bi;
                    }
                    runs.push((bi, text.len(), on));
                }
            }
        }
        let mut cx = x;
        for (a, b, on) in runs {
            if cx >= right {
                break;
            }
            let part = &text[a..b];
            let f = if on { fonts.1 } else { fonts.0 };
            g.text_in(&rect(cx, y, right, y + h), part, f, if on { self.t.match_fg } else { color }, DT_LINE);
            cx += g.text_w(part, f);
        }
        cx.min(right)
    }

    fn paint_overlay(&mut self, g: &Gfx) {
        self.overlay_bounds = None;
        if self.overlay.is_none() {
            return;
        }
        let c = self.client();
        self.hits.push((c, Hit::Backdrop));
        let b = self.overlay_box();
        let rh22 = self.s(22);
        let Some(ov) = &self.overlay else { return };
        match &ov.kind {
            OverlayKind::Pick { items, filtered, sel, .. } => {
                let files = self.pick_mode == crate::quickopen::PickMode::Files;
                let vis = (filtered.len() as i32).min(15);
                let total = rect(b.left, b.top, b.right, b.bottom + vis * rh22 + self.s(6));
                let shadow = rect(total.left - 1, total.top - 1, total.right + 1, total.bottom + 1);
                self.overlay_bounds = Some(shadow);
                g.round_rect(&shadow, self.s(8), crate::theme::blend_colorref(self.t.editor, 0, 0.5), None);
                g.round_rect(&total, self.s(6), self.t.widget_bg, Some(self.t.widget_border));
                let er = rect(b.left + self.s(6), b.top + self.s(7), b.right - self.s(6), b.top + self.s(35));
                g.fill(&er, self.t.input_bg);
                g.frame(&er, self.t.focus);
                let lr = rect(b.left, b.bottom, b.right, b.bottom + vis * rh22);
                let saved = g.clip(&lr);
                let scroll = self.scroll[Area::Pick as usize];
                let mut hits = Vec::new();
                // only the visible rows (Go to File lists every file of the repository)
                let first = (scroll / rh22).max(0) as usize;
                for (k, &ix) in filtered.iter().enumerate().skip(first).take(vis as usize + 2) {
                    let y = lr.top + k as i32 * rh22 - scroll;
                    let it = &items[ix];
                    let row = rect(b.left + self.s(6), y, b.right - self.s(6), y + rh22);
                    if k == *sel {
                        g.round_rect(&row, self.s(4), self.t.sel, None);
                    } else if self.hover == Hit::PickRow(k) {
                        g.round_rect(&row, self.s(4), self.t.hover, None);
                    }
                    let mut x = row.left + self.s(10);
                    if it.icon != '\0' {
                        if it.icon == 'B' {
                            draw_branch_icon(g, x + self.s(7), y + rh22 / 2, self.s(14), self.t.fg, self.scale);
                        } else {
                            g.icon(&xywh(x, y, self.s(16), rh22), it.icon, self.fonts.icon_small, self.t.fg);
                        }
                        x += self.s(22);
                    }
                    // Go to File: the first row of a group ("recently opened", "file results")
                    // carries its name, with a line above it like VS Code
                    let group = if files { self.qo.groups.iter().find(|(r, _)| *r == k).map(|(_, n)| *n) } else { None };
                    if group.is_some() && k > 0 {
                        g.hline(row.left, row.right, y, self.t.widget_border);
                    }
                    let right = if it.sep.is_empty() { group.unwrap_or("") } else { it.sep.as_str() };
                    let right_w = if right.is_empty() { 0 } else { g.text_w(right, self.fonts.small) + self.s(12) };
                    let (hl_label, hl_desc) = if files {
                        crate::quickopen::highlights(&self.qo.words, &it.label, &it.desc, &it.data)
                    } else {
                        (crate::fuzzy::substring_positions(&self.qo.words, &it.label), crate::fuzzy::substring_positions(&self.qo.words, &it.desc))
                    };
                    // changed files keep their git status color, like VS Code's decorations
                    let deco = if files { self.qo.deco.get(&it.data).map(|k| self.kind_color(*k)) } else { None };
                    let color = deco.unwrap_or(if k == *sel { self.t.fg_strong } else { self.t.fg });
                    let lim = row.right - right_w;
                    let lx = self.draw_highlighted(g, x, y, rh22, lim, &it.label, &hl_label, (self.fonts.ui, self.fonts.ui_bold), color);
                    if !it.desc.is_empty() && lx + self.s(10) < lim {
                        self.draw_highlighted(g, lx + self.s(8), y, rh22, lim, &it.desc, &hl_desc, (self.fonts.small, self.fonts.small), self.t.fg_dim);
                    }
                    if !right.is_empty() {
                        g.text_in(&rect(row.right - right_w, y, row.right - self.s(8), y + rh22), right, self.fonts.small, self.t.link, DT_LINE | DT_RIGHT);
                    }
                    // a row partly scrolled out doesn't cover the filter box
                    hits.push((rect(row.left, row.top.max(lr.top), row.right, row.bottom.min(lr.bottom)), Hit::PickRow(k)));
                }
                if filtered.is_empty() {
                    let msg = if files && self.qo.loading { "Loading files..." } else { "No matching results" };
                    g.text_in(&rect(b.left + self.s(16), b.bottom, b.right, b.bottom + rh22), msg, self.fonts.ui, self.t.fg_dim, DT_LINE);
                }
                g.unclip(saved);
                self.hits.push((total, Hit::None));
                self.hits.extend(hits);
                if filtered.len() > 15 {
                    self.draw_scrollbar(g, Area::Pick);
                }
            }
            OverlayKind::Input { prompt, .. } => {
                let total = rect(b.left, b.top, b.right, b.bottom + self.s(28));
                self.overlay_bounds = Some(total);
                g.round_rect(&total, self.s(6), self.t.widget_bg, Some(self.t.widget_border));
                let er = rect(b.left + self.s(6), b.top + self.s(7), b.right - self.s(6), b.top + self.s(35));
                g.fill(&er, self.t.input_bg);
                g.frame(&er, self.t.focus);
                g.text_in(&rect(b.left + self.s(10), b.bottom, b.right - self.s(10), b.bottom + self.s(24)), prompt, self.fonts.small, self.t.fg, DT_LINE);
                self.hits.push((total, Hit::None));
            }
            OverlayKind::Confirm { message, detail, buttons, sel, .. } => {
                let w = self.s(500).min(rw(&c) - self.s(40));
                let x = (rw(&c) - w) / 2;
                let tr = rect(x + self.s(76), 0, x + w - self.s(24), 2000);
                let mh = g.text_height(&tr, message, self.fonts.ui, DT_WORDBREAK | DT_NOPREFIX);
                let dh = if detail.is_empty() { 0 } else { g.text_height(&tr, detail, self.fonts.ui, DT_WORDBREAK | DT_NOPREFIX) + self.s(10) };
                let hgt = self.s(30) + mh + dh + self.s(70);
                let y = (rh(&c) - hgt) / 3;
                let box_ = rect(x, y, x + w, y + hgt);
                let shadow = rect(box_.left - 2, box_.top - 2, box_.right + 2, box_.bottom + 2);
                self.overlay_bounds = Some(shadow);
                g.round_rect(&shadow, self.s(8), crate::theme::blend_colorref(self.t.editor, 0, 0.5), None);
                g.round_rect(&box_, self.s(6), self.t.widget_bg, Some(self.t.widget_border));
                g.icon(&xywh(x + self.s(20), y + self.s(26), self.s(40), self.s(40)), I_WARN, self.fonts.icon_big, self.t.warning);
                g.text_in(&rect(tr.left, y + self.s(28), tr.right, y + self.s(28) + mh), message, self.fonts.ui, self.t.fg_strong, DT_WORDBREAK | DT_NOPREFIX);
                if !detail.is_empty() {
                    g.text_in(&rect(tr.left, y + self.s(38) + mh, tr.right, y + self.s(38) + mh + dh), detail, self.fonts.ui, self.t.fg, DT_WORDBREAK | DT_NOPREFIX);
                }
                let mut bx = box_.right - self.s(20);
                let by = box_.bottom - self.s(46);
                let mut hits = Vec::new();
                let n = buttons.len();
                for (i, label) in buttons.iter().enumerate().rev() {
                    let tw = (g.text_w(label, self.fonts.ui) + self.s(24)).max(self.s(80));
                    let br = rect(bx - tw, by, bx, by + self.s(28));
                    let primary = i == 0;
                    let hot = self.hover == Hit::DialogBtn(i);
                    let bg = if primary { if hot { self.t.accent_hover } else { self.t.accent } } else if hot { self.t.button2_hover } else { self.t.button2 };
                    g.fill(&br, bg);
                    if i == *sel {
                        g.frame(&rect(br.left - 2, br.top - 2, br.right + 2, br.bottom + 2), self.t.focus);
                    }
                    g.text_in(&br, label, self.fonts.ui, if primary { self.t.accent_fg } else { self.t.fg }, DT_LINE | DT_CENTER);
                    hits.push((br, Hit::DialogBtn(i)));
                    bx = br.left - self.s(8);
                }
                let _ = n;
                self.hits.push((box_, Hit::None));
                self.hits.extend(hits);
            }
        }
    }

    // ================================================================ input

    pub fn hit_test(&self, x: i32, y: i32) -> Hit {
        for (r, h) in self.hits.iter().rev() {
            if contains(r, x, y) {
                return *h;
            }
        }
        Hit::None
    }

    pub fn on_mouse_move(&mut self, x: i32, y: i32) {
        self.mouse = (x, y);
        // an application in a terminal that tracks the mouse gets its motion
        self.term_mouse_motion(x, y);
        if self.drag.is_some() {
            self.wrap_update();
        }
        if let Some(d) = &self.drag {
            match *d {
                Drag::Sash(s, start, orig) => {
                    let delta = match s {
                        Sash::Sidebar if self.st.sidebar_right => start - x,
                        Sash::Sidebar => x - start,
                        Sash::Group(_) => x - start,
                        _ => y - start,
                    };
                    match s {
                        Sash::Sidebar => self.st.sidebar_w = ((orig + delta) as f32 / self.scale) as i32,
                        Sash::Graph => {
                            let top = self.l.changes_header.top;
                            let flex = (self.l.branches_header.top - top - rh(&self.l.graph_header)).max(1);
                            self.st.graph_split = (((orig + delta) - top) as f32 / flex as f32).clamp(0.05, 0.95);
                        }
                        Sash::Branches => {
                            // the list grows upwards from the bottom of the side bar
                            self.st.branches_h = ((orig - delta).max(0) as f32 / self.scale).max(44.0) as i32;
                            if self.st.graph_open {
                                // keep the Changes / Graph boundary where it is
                                let top = self.l.changes_header.top;
                                let hdr = rh(&self.l.graph_header);
                                let br = self.s(self.st.branches_h).min(self.l.sidebar.bottom - hdr * 2 - self.s(80) - (self.l.button.bottom + self.s(72)));
                                let flex = (self.l.sidebar.bottom - br - hdr - top - hdr).max(1);
                                self.st.graph_split = ((self.l.graph_header.top - top) as f32 / flex as f32).clamp(0.05, 0.95);
                            }
                        }
                        Sash::Output => self.st.output_h = ((orig - delta) as f32 / self.scale) as i32,
                        Sash::Group(k) => self.drag_group_sash(k, start, orig, x),
                    }
                    self.layout();
                }
                Drag::HThumb(start, orig) => {
                    if let Some((track, tw, max)) = self.hbar() {
                        let ratio = max as f32 / (rw(&track) - tw).max(1) as f32;
                        self.hscroll = (orig + ((x - start) as f32 * ratio) as i32).clamp(0, max);
                        self.invalidate();
                    }
                }
                Drag::Thumb(a, start, orig) => {
                    let r = self.area_rect(a);
                    let content = self.content_h(a);
                    let view = rh(&r).max(1);
                    // the thumb travels view - th pixels for content - view of scrolling (th as
                    // in draw_scrollbar), so it stays under the pointer at its minimum size too
                    let th = ((view as f32 * view as f32 / content.max(1) as f32) as i32).max(self.s(20));
                    let ratio = (content - view).max(0) as f32 / (view - th).max(1) as f32;
                    self.scroll[a as usize] = orig + ((y - start) as f32 * ratio) as i32;
                    self.clamp_scroll(a);
                    self.invalidate();
                }
                Drag::TermSelect => {
                    if let Some(p) = self.term_pos_at(x, y) {
                        if let Some(t) = self.term_mut() {
                            if let Some((a, _)) = t.sel {
                                t.sel = Some((a, p));
                            }
                        }
                        // auto-scroll through the history; a full-screen app (less, vim) has
                        // none and would get arrow keys instead
                        let alt = self.term().is_some_and(|t| t.screen.in_alt_screen());
                        if !alt && y < self.term_rect().top {
                            self.term_scroll_by(1);
                        } else if !alt && y > self.term_rect().bottom {
                            self.term_scroll_by(-1);
                        }
                        self.invalidate();
                    }
                }
                Drag::EditSelect => self.editor_drag(x, y),
                Drag::TermFind(w) => self.term_find_drag(w, x),
                Drag::Tab(i, start, moved) => self.drag_tab(i, start, moved, x),
                Drag::Explorer(sx, sy) => self.explorer_drag(sx, sy, x, y),
                Drag::DiffSelect => {
                    if y > self.l.main_body.bottom - self.s(10) {
                        self.scroll_by(Area::Main, self.line_h());
                    } else if y < self.l.main_body.top + self.s(10) {
                        self.scroll_by(Area::Main, -self.line_h());
                    }
                    // the text selection stays on the side it started on
                    let side = if let MainView::Diff(d) = &self.view { d.tsel.map(|t| t.side) } else { None };
                    if let Some((_, p)) = self.diff_pos_at(x, y, side) {
                        if let MainView::Diff(d) = &mut self.view {
                            if let Some((a, _)) = d.sel {
                                d.sel = Some((a, p.0));
                            }
                            if let Some(t) = &mut d.tsel {
                                t.cur = p;
                            }
                        }
                    }
                    self.invalidate();
                }
            }
            return;
        }
        let h = self.hit_test(x, y);
        self.set_hover(h);
        self.hover_link(x, y);
    }

    /// Tab drag: once the mouse moved a few pixels, the dragged tab trades places with the
    /// tab under the mouse as soon as the mouse passes that tab's middle (so tabs of different
    /// widths don't flip back and forth). Pinned and unpinned tabs stay in their own group.
    fn drag_tab(&mut self, i: usize, start: i32, moved: bool, x: i32) {
        if !moved && (x - start).abs() < self.s(6) {
            return;
        }
        self.hide_tip();
        self.drag = Some(Drag::Tab(i, start, true));
        // over another group, or the side of a group's area: dropping it moves it there
        // (groups.rs), it isn't reordered meanwhile
        let hd = self.l.main_header;
        if self.tab_drop_target(x, self.mouse.1).is_some() || x < hd.left || x >= hd.right {
            self.invalidate();
            return;
        }
        let in_strip = |r: &RECT| r.left >= hd.left && r.right <= hd.right && r.top >= hd.top && r.bottom <= hd.bottom;
        let mut tabs: Vec<(usize, RECT)> = self.hits.iter().filter_map(|(r, h)| if let Hit::Tab(t) = h { Some((*t, *r)).filter(|(_, r)| in_strip(r)) } else { None }).collect();
        tabs.sort_by_key(|(t, _)| *t);
        let (lo, hi) = self.tab_drag_range(i);
        let mut to = i;
        for &(t, r) in &tabs {
            let mid = (r.left + r.right) / 2;
            if (t > i && x > mid && t <= hi) || (t < i && x < mid && t >= lo) {
                // the farthest tab passed wins (fast drags skip over several tabs)
                if (t > i && t > to) || (t < i && (to == i || t < to)) {
                    to = t;
                }
            }
        }
        if to != i {
            self.move_tab(i, to);
            // until the strip repaints, lay the tabs' hit areas out in the new order so the
            // next mouse move already sees where the tabs are now
            if let (Some(pi), Some(pt)) = (tabs.iter().position(|(t, _)| *t == i), tabs.iter().position(|(t, _)| *t == to)) {
                let (first, mut x) = (tabs[0].0, tabs[0].1.left);
                let mut rs: Vec<RECT> = tabs.iter().map(|(_, r)| *r).collect();
                let moved = rs.remove(pi);
                rs.insert(pt, moved);
                self.hits.retain(|(r, h)| !(matches!(h, Hit::Tab(_) | Hit::TabClose(_)) && in_strip(r)));
                for (k, r) in rs.iter().enumerate() {
                    let w = r.right - r.left;
                    self.hits.push((rect(x, r.top, x + w, r.bottom), Hit::Tab(first + k)));
                    x += w;
                }
            }
        }
        self.drag = Some(Drag::Tab(to, start, true));
        self.invalidate();
    }

    // ------------------------------------------------------------- tooltips

    /// Sets the hovered item; a tooltip for it shows after a short delay (shorter while
    /// another tooltip is showing, so moving along a toolbar reads each button quickly).
    pub fn set_hover(&mut self, h: Hit) {
        if h == self.hover {
            return;
        }
        let warm = self.tip.is_some();
        self.hover = h;
        self.hide_tip();
        unsafe {
            KillTimer(self.hwnd, TIMER_TIP);
            if self.drag.is_none() && self.tooltip_text(h).is_some() {
                SetTimer(self.hwnd, TIMER_TIP, if warm { 120 } else { 600 }, None);
            }
        }
        self.invalidate();
    }

    /// Hover delay elapsed: shows the tooltip of the hovered item.
    pub fn show_tip(&mut self) {
        unsafe {
            KillTimer(self.hwnd, TIMER_TIP);
        }
        if self.drag.is_none() && self.group_tooltip(self.hover).is_some() {
            self.tip = Some((self.hover, self.mouse.0, self.mouse.1));
            self.invalidate();
        }
    }

    pub fn hide_tip(&mut self) {
        unsafe {
            KillTimer(self.hwnd, TIMER_TIP);
        }
        if self.tip.take().is_some() {
            self.invalidate();
        }
    }

    /// "Title (Shortcut)" for command `c`.
    fn with_shortcut(title: &str, c: Cmd) -> String {
        let key = crate::app::cmd_key(c);
        if key.is_empty() {
            title.to_string()
        } else {
            format!("{title} ({key})")
        }
    }

    /// Tooltip of a command button: the command's title without its category, or a text that
    /// says what the button does in its current state.
    fn cmd_tooltip(&self, c: Cmd) -> String {
        let title = match c {
            Cmd::Palette => "Show All Commands",
            Cmd::ClaudeNew => "New Claude Code Session",
            Cmd::CodexNew => "New Codex Session",
            Cmd::CursorNew => "New Cursor Agent Session",
            Cmd::ToggleTheme => if self.t.dark { "Switch to the Light Theme" } else { "Switch to the Dark Theme" },
            Cmd::ToggleCompact => if self.st.compact_diff { "Show All Lines" } else { "Collapse Unchanged Regions" },
            Cmd::ToggleInline => if self.st.inline_diff { "Show Side by Side" } else { "Show Inline" },
            Cmd::NextChange if matches!(self.view, MainView::File(_)) => "Next Conflict",
            Cmd::PrevChange if matches!(self.view, MainView::File(_)) => "Previous Conflict",
            Cmd::ToggleGraphAll => {
                return if self.st.graph_all {
                    "Showing all branches. Click to show the current branch only".into()
                } else {
                    "Showing the current branch (Auto). Click to show all branches".into()
                }
            }
            Cmd::GraphPickRefs => return format!("Showing {}. Click to pick the branches to show", if self.hist.filter.is_some() { format!("'{}'", self.graph_filter_label()) } else if self.st.graph_all { "all branches".into() } else { "the current branch and its upstream (Auto)".into() }),
            Cmd::GraphClearSearch => "Clear Search (Escape)",
            Cmd::TogglePanelMax => if self.panel_mode() == PanelMode::Normal { "Maximize Panel Size" } else { "Restore Panel Size" },
            Cmd::ToggleTerminal if self.st.output_visible => "Hide Panel",
            Cmd::About => "About DevDeck",
            Cmd::Refresh => "Refresh",
            Cmd::Commit => "Commit",
            Cmd::FetchAll => "Fetch From All Remotes",
            Cmd::DeleteGoneBranches => "Delete Branches With Gone Remotes",
            Cmd::Publish => "Publish Branch: push it to a remote and track it",
            Cmd::StashView => "View Stashes",
            Cmd::ChangeEol => "Select End of Line Sequence",
            Cmd::ChangeEncoding => "Select Encoding",
            _ => {
                let t = COMMANDS.iter().find(|(k, _, _)| *k == c).map(|(_, t, _)| *t).unwrap_or("");
                t.split_once(": ").map(|(_, rest)| rest).unwrap_or(t)
            }
        };
        Self::with_shortcut(title, c)
    }

    /// Text of the tooltip for `h`, if it has one.
    pub fn tooltip_text(&self, h: Hit) -> Option<String> {
        let file_line = |f: &git::FileChange| {
            let mut s = format!("{} \u{2022} {}", f.path, f.tooltip());
            if let Some(o) = &f.orig {
                s += &format!("\nRenamed from {o}");
            }
            s
        };
        let group_of_row = |i: usize| match self.crows.get(i) {
            Some(CRow::Group(g)) => Some(*g),
            Some(CRow::Dir(d)) => self.cdirs.get(*d).map(|d| d.group),
            Some(CRow::File(f)) => self.file(*f).map(|f| f.group),
            None => None,
        };
        let t: String = match h {
            Hit::Cmd(c) => self.cmd_tooltip(c),
            Hit::Find(w) => self.find_tooltip(w)?,
            Hit::GroupRow(i) => {
                let g = group_of_row(i)?;
                let n = self.status().map(|s| s.count(g)).unwrap_or(0);
                format!("{}: {n} file{}", group_label(g), if n == 1 { "" } else { "s" })
            }
            Hit::GroupAct(i, a) => match (a, group_of_row(i)?) {
                (0, Group::Merge) => "Stage All Merge Changes".into(),
                (0, Group::Untracked) => "Stage All Untracked Changes".into(),
                (2, Group::Untracked) => "Discard All Untracked Changes".into(),
                (0, _) => "Stage All Changes".into(),
                (1, _) => "Unstage All Changes".into(),
                _ => "Discard All Changes".into(),
            },
            Hit::DirRow(i) => match self.crows.get(i) {
                Some(CRow::Dir(d)) => self.cdirs.get(*d)?.path.clone(),
                _ => return None,
            },
            Hit::DirAct(_, a) => match a {
                0 => "Stage Changes in This Folder",
                1 => "Unstage Changes in This Folder",
                _ => "Discard Changes in This Folder",
            }
            .into(),
            Hit::FileRow(i) => match self.crows.get(i) {
                Some(CRow::File(f)) => file_line(self.file(*f)?),
                _ => return None,
            },
            Hit::FileAct(i, a) => match (a, group_of_row(i)?) {
                (0, Group::Merge) => "Stage Changes (Mark Resolved)".into(),
                (0, _) => "Stage Changes".into(),
                (1, _) => "Unstage Changes".into(),
                (2, _) => "Discard Changes".into(),
                _ => "Open File".into(),
            },
            Hit::CommitBtn => {
                let s = self.status()?;
                let (_, _, kind) = self.action_button();
                match kind {
                    1 => format!("Sync Changes: pull {} and push {} commit{}", s.behind, s.ahead, if s.ahead == 1 { "" } else { "s" }),
                    2 => format!("Publish Branch: push '{}' to a remote", s.branch.clone().unwrap_or_default()),
                    _ if s.rebasing => "Continue Rebase".into(),
                    _ if s.merging => "Commit the Merge (Ctrl+Enter)".into(),
                    _ if s.count(Group::Staged) > 0 => "Commit Staged Changes (Ctrl+Enter)".into(),
                    _ => "Commit (Ctrl+Enter)".into(),
                }
            }
            Hit::CommitDrop => "More Commit Actions...".into(),
            Hit::ActionBtn => "Views and More Actions...".into(),
            Hit::GraphRow(i) => {
                let c = self.commits.get(i)?;
                if crate::history::is_synthetic(c) {
                    return Some(self.change_node_tooltip(c));
                }
                let msg: Vec<&str> = c.message.trim_end().lines().take(8).collect();
                let refs: Vec<&str> = c.refs.iter().map(|d| d.name.as_str()).collect();
                let mut s = msg.join("\n");
                s += &format!("\n\n{} <{}>\n{}  \u{2022}  {}", c.author, c.email, win::fmt_date(c.date), &c.hash[..10.min(c.hash.len())]);
                if !refs.is_empty() {
                    s += &format!("\n{}", refs.join(", "));
                }
                s
            }
            Hit::GraphMore => "Load More Commits".into(),
            Hit::BranchRow(i) => match self.brows.get(i)? {
                BRow::Group { label, count, .. } => format!("{label}: {count}"),
                BRow::Ref(_) => {
                    let r = self.branch_ref(i)?;
                    let mut s = r.name.clone();
                    if let Some(u) = &r.upstream {
                        s += &format!("\nUpstream: {u}");
                        if !r.track.is_empty() {
                            s += &format!(" ({})", r.track);
                        }
                    }
                    s += &format!("\n{}  {}", &r.sha[..8.min(r.sha.len())], r.subject);
                    s
                }
            },
            Hit::BranchesHeader => if self.st.branches_open { "Collapse Branches" } else { "Expand Branches" }.into(),
            Hit::GraphHeader => if self.st.graph_open { "Collapse Graph" } else { "Expand Graph" }.into(),
            Hit::ReposHeader => if self.st.repos_open { "Collapse Repositories" } else { "Expand Repositories" }.into(),
            Hit::RepoRow(i) => self.repo_row_tip(i)?,
            Hit::RepoMore => "Switch Repository...".into(),
            Hit::PanelMenu => "Panel Size...".into(),
            Hit::Tab(i) => {
                let t = self.tabs.get(i)?;
                let (title, desc) = self.tab_title(i);
                // files and diffs: the full path (diffs add what they compare)
                let extra = if matches!(self.tab_view(i), MainView::Diff(_)) { desc.clone() } else { String::new() };
                let path = self.view_file(self.tab_view(i));
                let mut s = match (path, self.folder()) {
                    (Some(p), Some(root)) => format!("{}\n{extra}", root.join(&p).display().to_string().replace('/', "\\")),
                    _ if !desc.is_empty() && desc != title => format!("{title}\n{desc}"),
                    _ => title,
                };
                if t.pinned {
                    s += "\nPinned";
                } else if t.preview {
                    s += "\nPreview (double-click to keep it open)";
                }
                s.trim_end().to_string()
            }
            Hit::TabClose(i) => {
                let t = self.tabs.get(i)?;
                if t.pinned {
                    "Unpin".into()
                } else if self.tab_dirty(i) {
                    "Close (Ctrl+W), unsaved changes".into()
                } else {
                    "Close (Ctrl+W)".into()
                }
            }
            Hit::ExplorerRow(i) => {
                let r = self.ex.rows.get(i)?;
                let root = self.folder()?;
                root.join(&r.path).display().to_string().replace('/', "\\")
            }
            Hit::ExplorerHeader => self.folder()?.display().to_string(),
            Hit::ActivityView(0) => {
                let n = self.repo.as_ref().map(|r| r.status.files.len()).unwrap_or(0);
                let base = "Source Control (Ctrl+Shift+G)";
                if n > 0 {
                    format!("{base}\n{n} pending change{}", if n == 1 { "" } else { "s" })
                } else {
                    base.into()
                }
            }
            Hit::ActivityView(2) => "Search (Ctrl+Shift+F)".into(),
            Hit::ActivityView(_) => "Explorer (Ctrl+Shift+E)".into(),
            Hit::Search(w) => self.search_tooltip(w)?,
            Hit::SearchRow(i) => self.search_row_tooltip(i)?,
            Hit::SearchAct(i, a) => self.search_act_tooltip(i, a)?,
            Hit::DiffBlock(usize::MAX, a) => {
                let untracked = matches!(&self.view, MainView::Diff(d) if d.kind == DiffKind::Untracked);
                let merge = matches!(&self.view, MainView::File(f) if f.change.as_ref().is_some_and(|c| c.group == Group::Merge));
                match a {
                    0 if untracked => "Stage File",
                    0 if merge => "Stage Changes (Mark Resolved)",
                    0 => "Stage Changes",
                    1 => "Unstage Changes",
                    2 => "Discard Changes",
                    _ => "Open File",
                }
                .into()
            }
            Hit::DiffBlock(_, a) => match a {
                0 => "Stage the changes of this block",
                1 => "Unstage the changes of this block",
                _ => "Revert this block (discards its changes)",
            }
            .into(),
            Hit::DiffBack => "Back to the Commit".into(),
            Hit::CommitFile(i) => match &self.view {
                MainView::Commit(cv) => file_line(cv.files.get(i)?),
                _ => return None,
            },
            Hit::Conflict(_, w) => match w {
                0 => "Keep the current change (ours) and drop the incoming one",
                1 => "Keep the incoming change (theirs) and drop the current one",
                _ => "Keep both changes, the current one first",
            }
            .into(),
            Hit::ToastClose(_) => "Close Notification".into(),
            Hit::ToastOutput => "Show the git commands and their output".into(),
            Hit::ToastCode(i) => format!("Copy: {}", self.toasts.get(i)?.code.as_ref()?),
            Hit::ToastLink(i) => format!("Open {}", self.toasts.get(i)?.link.as_ref()?),
            Hit::ToastAct(i, k) => match &self.toasts.get(i)?.actions.get(k as usize)?.act {
                ToastAct::Copy(s) => format!("Copy to the clipboard: {s}"),
                ToastAct::Open(url) => format!("Open {url}"),
                ToastAct::Run(shell) => format!("Run in a new terminal: {}", shell.cmd),
            },
            Hit::StatusBranch => {
                let s = self.status()?;
                let head = s.branch.clone().unwrap_or_else(|| format!("{} (detached)", s.head.as_deref().map(|h| &h[..h.len().min(8)]).unwrap_or("no commits")));
                let mut t = format!("{head}\nCheckout Branch or Tag...");
                let marks: Vec<&str> = [(s.count(Group::Changes) + s.count(Group::Untracked) > 0, "* unstaged changes"), (s.count(Group::Staged) > 0, "+ staged changes"), (s.count(Group::Merge) > 0, "! merge conflicts")].into_iter().filter(|(on, _)| *on).map(|(_, m)| m).collect();
                if !marks.is_empty() {
                    t += &format!("\n{}", marks.join(", "));
                }
                t
            }
            Hit::StatusSync => {
                let s = self.status()?;
                format!("Synchronize Changes with {}\n{} incoming, {} outgoing commit{}", s.upstream.clone().unwrap_or_default(), s.behind, s.ahead, if s.ahead == 1 { "" } else { "s" })
            }
            Hit::Recent(i) => format!("Open {}", self.st.recent.get(i)?),
            Hit::Welcome(id) => match id {
                0 => "Open a folder (Ctrl+O)",
                1 => "Clone a repository from a URL",
                3 => "Open one of the repositories in the subfolders of this folder",
                _ => "Create a Git repository in this folder",
            }
            .into(),
            Hit::PanelTab(0) => "Output (Ctrl+J): the git commands DevDeck runs".into(),
            Hit::PanelTab(_) => "Terminal (Ctrl+`)".into(),
            Hit::TermShellMenu => "Launch Profile and Terminal Actions...".into(),
            Hit::TermKillPanel => "Kill the Active Terminal".into(),
            Hit::TermTab(i) => {
                let t = self.terms.get(i)?;
                let mut s = format!("{}\nShell: {}", self.term_display_name(i), t.shell.name);
                if t.exited.is_some() {
                    s += "\nThe process has exited";
                }
                s
            }
            Hit::TermTabKill(_) => "Kill Terminal".into(),
            Hit::CaptionMin => "Minimize".into(),
            Hit::CaptionMax => if unsafe { IsZoomed(self.hwnd) } != 0 { "Restore Down" } else { "Maximize" }.into(),
            Hit::CaptionClose => "Close".into(),
            Hit::None | Hit::Backdrop | Hit::ToastBody(_) | Hit::FindBox | Hit::HThumb | Hit::HTrack | Hit::Sash(_) | Hit::DiffRow(_) | Hit::EditorText | Hit::Thumb(_) | Hit::PickRow(_) | Hit::DialogBtn(_) | Hit::TermBody | Hit::EditorTerm => return None,
            Hit::DiffFold(_) => "Show the hidden lines".into(),
        };
        Some(t)
    }

    /// Paints the tooltip box under the mouse (above it near the bottom of the window).
    fn paint_tip(&mut self, g: &Gfx) {
        self.tip_bounds = None;
        let Some((h, mx, my)) = self.tip else { return };
        if h != self.hover {
            return;
        }
        let Some(text) = self.group_tooltip(h) else { return };
        let c = self.client();
        let pad = self.s(7);
        let max_w = self.s(460).min(rw(&c) - self.s(16));
        let tw = text.lines().map(|l| g.text_w(l, self.fonts.small)).max().unwrap_or(0).min(max_w - 2 * pad);
        let th = g.text_height(&xywh(0, 0, tw, 10000), &text, self.fonts.small, DT_WORDBREAK | DT_NOPREFIX);
        let (w, hgt) = (tw + 2 * pad, th + 2 * pad - self.s(2));
        let mut x = mx - self.s(4);
        let mut y = my + self.s(22);
        if y + hgt > c.bottom - self.s(4) {
            y = my - hgt - self.s(10);
        }
        x = x.min(c.right - w - self.s(6)).max(self.s(6));
        y = y.max(self.s(4));
        let b = xywh(x, y, w, hgt);
        g.round_rect(&b, self.s(4), self.t.widget_bg, Some(self.t.widget_border));
        g.text_in(&rect(b.left + pad, b.top + pad - self.s(1), b.right - pad, b.bottom), &text, self.fonts.small, self.t.fg, DT_WORDBREAK | DT_NOPREFIX);
        self.tip_bounds = Some(b);
    }

    pub fn cursor_for(&self, x: i32, y: i32) -> Option<windows_sys::core::PCWSTR> {
        if self.link.is_some() {
            return Some(IDC_HAND);
        }
        match self.hit_test(x, y) {
            Hit::Sash(Sash::Sidebar | Sash::Group(_)) => Some(IDC_SIZEWE),
            Hit::Sash(_) => Some(IDC_SIZENS),
            Hit::TermBody | Hit::EditorTerm | Hit::EditorText | Hit::DiffRow(_) | Hit::Find(crate::find::F_FIND_INPUT | crate::find::F_REPLACE_INPUT | crate::term_find::TF_PANEL_INPUT | crate::term_find::TF_EDITOR_INPUT) | Hit::Search(crate::search::S_FIND_INPUT | crate::search::S_REPLACE_INPUT | crate::search::S_INCLUDE_INPUT | crate::search::S_EXCLUDE_INPUT) => Some(IDC_IBEAM),
            // everything that does something when clicked: buttons, links, tabs, list rows
            Hit::Cmd(_)
            | Hit::GroupRow(_)
            | Hit::GroupAct(..)
            | Hit::DirRow(_)
            | Hit::DirAct(..)
            | Hit::FileRow(_)
            | Hit::FileAct(..)
            | Hit::CommitBtn
            | Hit::CommitDrop
            | Hit::ActionBtn
            | Hit::GraphRow(_)
            | Hit::GraphMore
            | Hit::BranchRow(_)
            | Hit::BranchesHeader
            | Hit::GraphHeader
            | Hit::ReposHeader
            | Hit::RepoRow(_)
            | Hit::RepoMore
            | Hit::PanelMenu
            | Hit::Tab(_)
            | Hit::TabClose(_)
            | Hit::ExplorerRow(_)
            | Hit::ActivityView(_)
            | Hit::DiffBlock(..)
            | Hit::DiffFold(_)
            | Hit::DiffBack
            | Hit::CommitFile(_)
            | Hit::Conflict(..)
            | Hit::PickRow(_)
            | Hit::DialogBtn(_)
            | Hit::ToastClose(_)
            | Hit::ToastOutput
            | Hit::ToastCode(_)
            | Hit::ToastLink(_)
            | Hit::ToastAct(..)
            | Hit::StatusBranch
            | Hit::StatusSync
            | Hit::Recent(_)
            | Hit::Welcome(_)
            | Hit::PanelTab(_)
            | Hit::TermShellMenu
            | Hit::TermKillPanel
            | Hit::TermTab(_)
            | Hit::TermTabKill(_)
            | Hit::Find(_)
            | Hit::Search(_)
            | Hit::SearchRow(_)
            | Hit::SearchAct(..) => Some(IDC_HAND),
            // scroll bar thumbs, the caption buttons (arrow, like every Windows title bar) and
            // empty space keep the arrow
            Hit::None | Hit::Backdrop | Hit::ToastBody(_) | Hit::ExplorerHeader | Hit::Thumb(_) | Hit::HThumb | Hit::HTrack | Hit::CaptionMin | Hit::CaptionMax | Hit::CaptionClose | Hit::FindBox => None,
        }
    }

    fn area_at(&self, x: i32, y: i32) -> Option<Area> {
        if self.overlay.is_some() {
            return Some(Area::Pick);
        }
        for a in [Area::Explorer, Area::Search, Area::Changes, Area::Branches, Area::Graph, Area::Main, Area::Output] {
            if a == Area::Output && !self.st.output_visible {
                continue;
            }
            if contains(&self.area_rect(a), x, y) {
                return Some(a);
            }
        }
        None
    }

    pub fn on_wheel(&mut self, x: i32, y: i32, delta: i32, horizontal: bool) {
        self.hide_tip();
        // over the tabs: the tab strip scrolls sideways, like VS Code's
        if matches!(self.hit_test(x, y), Hit::Tab(_) | Hit::TabClose(_)) {
            if (self.tab_wheel > 0) != (delta > 0) {
                self.tab_wheel = 0;
            }
            self.tab_wheel = self.tab_wheel.saturating_add(delta);
            let steps = self.tab_wheel / 120;
            self.tab_wheel %= 120;
            let ts = self.tab_scroll;
            let first = (ts.first as i64 - steps as i64).clamp(0, ts.max_first as i64) as usize;
            if first != ts.first {
                self.tab_scroll = TabScroll { first, held: Some(self.tab_active), ..ts };
                self.hover_stale = true;
                self.invalidate();
            }
            return;
        }
        let Some(a) = self.area_at(x, y) else { return };
        let term = match a {
            Area::Output if self.st.panel_terminal => Some(self.panel_term()),
            Area::Main if matches!(self.view, MainView::Terminal(_)) => Some(self.editor_term()),
            _ => None,
        };
        if let Some(t) = term {
            if let Some(i) = t {
                self.term_wheel(i, delta, x, y);
            }
            return;
        }
        let step = if a == Area::Main { self.line_h() } else { self.s(22) };
        // the lines a notch scrolls are the Windows setting's (a page less a line for "one
        // screen at a time")
        let notch = match win::wheel_scroll_lines() {
            Some(n) => n * step,
            None => (rh(&self.area_rect(a)) - step).max(step),
        };
        let amount = -(delta as f32 / 120.0 * notch as f32) as i32;
        if horizontal && a == Area::Main {
            self.hscroll = (self.hscroll + amount).clamp(0, self.diff_hscroll_max());
            self.invalidate();
            return;
        }
        self.scroll_by(a, amount);
        if a == Area::Graph && self.has_more && !self.log_loading {
            let r = self.area_rect(a);
            if self.scroll[a as usize] + rh(&r) >= self.content_h(a) - self.s(22) * 5 {
                self.load_log(true);
            }
        }
        // the rows under the pointer change only once the scrolled list is painted
        self.hover_stale = true;
        if self.drag.is_some() {
            // a drag selection follows the scroll
            let (mx, my) = self.mouse;
            self.on_mouse_move(mx, my);
        }
    }

    pub(crate) fn select_file_row(&mut self, i: usize, ctrl: bool, shift: bool) {
        let Some(CRow::File(fi)) = self.crows.get(i).copied() else { return };
        let Some(f) = self.file(fi).cloned() else { return };
        let key = (group_id(f.group), f.path.clone());
        if ctrl {
            if !self.sel.remove(&key) {
                self.sel.insert(key);
            }
            self.anchor_row = Some(i);
        } else if shift {
            let a = self.anchor_row.unwrap_or(i);
            let (lo, hi) = (a.min(i), a.max(i));
            self.sel.clear();
            for r in lo..=hi {
                if let Some(ff) = self.crows.get(r).and_then(|c| if let CRow::File(x) = c { self.file(*x) } else { None }) {
                    self.sel.insert((group_id(ff.group), ff.path.clone()));
                }
            }
        } else {
            self.sel.clear();
            self.sel.insert(key);
            self.anchor_row = Some(i);
        }
        self.focus_row = Some(i);
        self.focus = Focus::Changes;
    }

    /// Collapses / expands the tree folder at row `i` (`expand`: None toggles).
    fn toggle_dir(&mut self, i: usize, expand: Option<bool>) {
        let Some(CRow::Dir(d)) = self.crows.get(i).copied() else { return };
        let Some(dr) = self.cdirs.get(d) else { return };
        let key = (group_id(dr.group), dr.path.clone());
        let collapsed = self.collapsed_dirs.contains(&key);
        let collapse = expand.map(|e| !e).unwrap_or(!collapsed);
        self.focus_row = Some(i);
        self.focus = Focus::Changes;
        if collapse == collapsed {
            return;
        }
        if collapse {
            self.collapsed_dirs.insert(key);
        } else {
            self.collapsed_dirs.remove(&key);
        }
        self.rebuild_changes();
        self.clamp_scroll(Area::Changes);
    }

    pub(crate) fn open_row(&mut self, i: usize) {
        if let Some(f) = self.crows.get(i).copied().and_then(|c| if let CRow::File(fi) = c { self.file(fi).cloned() } else { None }) {
            self.open_change(f, false);
        }
    }

    /// Opens the working tree version of the files in editor tabs (the last one active), like
    /// VS Code's "Open File". Files that no longer exist on disk (deletions) are skipped.
    fn open_files_in_editor(&mut self, files: Vec<git::FileChange>) {
        let Some(r) = self.root() else { return };
        let (exist, gone): (Vec<_>, Vec<_>) = files.into_iter().partition(|f| r.join(&f.path).is_file());
        if exist.is_empty() {
            if let Some(f) = gone.first() {
                self.error(format!("'{}' no longer exists on disk.", f.path));
            }
            return;
        }
        for f in exist {
            // file tabs have paths of the open folder
            let p = self.folder_path(&f.path);
            self.open_file_viewer(p, true);
        }
        self.focus = Focus::Main;
    }

    pub fn file_action(&mut self, files: Vec<git::FileChange>, a: u8) {
        match a {
            0 => self.stage(files),
            1 => self.unstage(files),
            2 => self.discard(files),
            3 => self.open_files_in_editor(files),
            4 => {
                if let Some(r) = self.root() {
                    for f in files {
                        win::shell_open(&r.join(&f.path).display().to_string().replace('/', "\\"));
                    }
                }
            }
            _ => {}
        }
    }

    /// Where the keyboard goes when it leaves the terminal: the side bar's list, or the editor
    /// while the side bar is hidden (arrows and Del must not act on a list nobody sees).
    pub fn side_focus(&self) -> Focus {
        if !self.st.sidebar_visible {
            Focus::Main
        } else if self.st.side_view == 1 {
            Focus::Explorer
        } else if self.st.side_view == 2 {
            Focus::Search
        } else {
            Focus::Changes
        }
    }

    pub fn on_lbutton_down(&mut self, x: i32, y: i32, ctrl: bool, shift: bool) {
        self.hide_tip();
        self.wrap_update();
        let hit = self.hit_test(x, y);
        if self.focus == Focus::Terminal && !matches!(hit, Hit::TermBody | Hit::EditorTerm | Hit::TermShellMenu | Hit::TermTab(_) | Hit::TermTabKill(_) | Hit::PanelTab(_) | Hit::Cmd(_) | Hit::Sash(_) | Hit::FindBox | Hit::Find(crate::term_find::TF_BASE..)) {
            self.focus = self.side_focus();
        }
        unsafe {
            // the find widget's buttons leave the keyboard where it is (its boxes or the editor)
            if GetFocus() != self.hwnd && hit != Hit::Backdrop && !matches!(hit, Hit::None | Hit::Find(_) | Hit::FindBox | Hit::Search(_)) && self.overlay.is_none() {
                SetFocus(self.hwnd);
            }
            SetCapture(self.hwnd);
        }
        // Ctrl+click on a link (terminal, editor, diff, Output) follows it
        if ctrl && self.follow_link(hit, x, y) {
            return;
        }
        match hit {
            Hit::CaptionMin | Hit::CaptionMax | Hit::CaptionClose => unsafe {
                ReleaseCapture();
                let sc = match hit {
                    Hit::CaptionMin => SC_MINIMIZE,
                    Hit::CaptionMax if IsZoomed(self.hwnd) != 0 => SC_RESTORE,
                    Hit::CaptionMax => SC_MAXIMIZE,
                    _ => SC_CLOSE,
                };
                PostMessageW(self.hwnd, WM_SYSCOMMAND, sc as usize, 0);
            },
            Hit::None => {
                if self.overlay.is_none() {
                    unsafe {
                        SetFocus(self.hwnd);
                    }
                }
            }
            Hit::Backdrop => self.close_overlay(),
            // the terminal find widget's box: the caret goes under the pointer, dragging selects
            Hit::Find(w @ (crate::term_find::TF_PANEL_INPUT | crate::term_find::TF_EDITOR_INPUT)) => self.term_find_press(w, x, shift),
            Hit::Find(w) => {
                unsafe {
                    ReleaseCapture();
                }
                self.find_click(w);
            }
            Hit::FindBox => {}
            Hit::Search(w) => {
                unsafe {
                    ReleaseCapture();
                }
                self.search_click(w);
            }
            Hit::SearchRow(i) => {
                unsafe {
                    SetFocus(self.hwnd);
                }
                self.search_activate(i, false);
            }
            Hit::SearchAct(i, a) => self.search_act(i, a),
            Hit::Sash(s) => {
                let orig = match s {
                    Sash::Sidebar => rw(&self.l.sidebar),
                    Sash::Graph => self.l.graph_header.top,
                    Sash::Branches => rh(&self.l.branches),
                    Sash::Output => rh(&self.l.output),
                    Sash::Group(k) => rw(&self.group_rects(k).0),
                };
                let horizontal = matches!(s, Sash::Sidebar | Sash::Group(_));
                self.drag = Some(Drag::Sash(s, if horizontal { x } else { y }, orig));
            }
            Hit::Thumb(a) => self.drag = Some(Drag::Thumb(a, y, self.scroll[a as usize])),
            Hit::HThumb => self.drag = Some(Drag::HThumb(x, self.hscroll)),
            // a click beside the thumb scrolls by a page
            Hit::HTrack => {
                if let Some((track, tw, max)) = self.hbar() {
                    let thumb_x = track.left + ((rw(&track) - tw) as f32 * self.hscroll.min(max) as f32 / max as f32) as i32;
                    let page = (rw(&track) - self.fonts.mono_w * 4).max(self.fonts.mono_w);
                    self.hscroll = if x < thumb_x { self.hscroll.min(max) - page } else { self.hscroll + page }.clamp(0, max);
                    self.invalidate();
                }
            }
            Hit::Cmd(c) => self.exec(c),
            Hit::ActionBtn => self.more_menu(x, y),
            Hit::GroupRow(i) => {
                if let Some(CRow::Group(g)) = self.crows.get(i).copied() {
                    let id = group_id(g) as usize;
                    self.collapsed[id] = !self.collapsed[id];
                    self.focus_row = Some(i);
                    self.focus = Focus::Changes;
                    self.rebuild_changes();
                    self.clamp_scroll(Area::Changes);
                }
            }
            Hit::GroupAct(i, a) => {
                if let Some(CRow::Group(g)) = self.crows.get(i).copied() {
                    match (g, a) {
                        (Group::Merge, 0) => {
                            let files = self.status().map(|s| s.files.iter().filter(|f| f.group == Group::Merge).cloned().collect()).unwrap_or_default();
                            self.stage(files);
                        }
                        (Group::Staged, 1) => self.unstage_all(),
                        (Group::Changes, 0) => self.stage_all(),
                        (Group::Changes, 2) => self.discard_all(),
                        (Group::Untracked, 0) => self.stage_all_untracked(),
                        (Group::Untracked, 2) => self.discard_all_untracked(),
                        _ => {}
                    }
                }
            }
            Hit::DirRow(i) => self.toggle_dir(i, None),
            Hit::DirAct(i, a) => {
                if let Some(CRow::Dir(d)) = self.crows.get(i).copied() {
                    let files = self.dir_files(d);
                    self.file_action(files, a);
                }
            }
            Hit::FileRow(i) => {
                self.select_file_row(i, ctrl, shift);
                if !ctrl && !shift {
                    self.open_row(i);
                }
            }
            Hit::FileAct(i, a) => {
                let files = self.selected_files(Some(i));
                self.file_action(files, a);
            }
            Hit::CommitBtn => {
                let (_, _, kind) = self.action_button();
                match kind {
                    1 => self.sync(),
                    2 => self.publish(),
                    _ => self.exec(Cmd::Commit),
                }
            }
            Hit::CommitDrop => {
                let mut m = Menu::new();
                let items = vec![
                    m.cmd("Commit", Cmd::Commit),
                    m.cmd("Commit (Amend)", Cmd::CommitAmend),
                    m.cmd("Commit All", Cmd::CommitAll),
                    MenuItem::Sep,
                    m.cmd("Commit & Push", Cmd::CommitPush),
                    m.cmd("Commit & Sync", Cmd::CommitSync),
                    MenuItem::Sep,
                    m.cmd("Commit (Signed Off)", Cmd::CommitSignedOff),
                    m.cmd("Commit All (Signed Off)", Cmd::CommitAllSignedOff),
                    m.cmd("Commit (No Verify)", Cmd::CommitNoVerify),
                    m.cmd("Commit Empty", Cmd::CommitEmpty),
                ];
                let b = self.l.button;
                self.show_menu(b.left, b.bottom, items, m);
            }
            Hit::GraphRow(i) => {
                self.graph_sel = Some(i);
                self.focus = Focus::Graph;
                if let Some(c) = self.commits.get(i).cloned() {
                    self.open_graph_item(c, false);
                }
            }
            Hit::GraphMore => self.load_log(true),
            Hit::Tab(i) => {
                self.focus = Focus::Main;
                self.activate_tab(i);
                self.sync_term_focus();
                // dragging the tab reorders it
                self.drag = Some(Drag::Tab(i, x, false));
            }
            Hit::ActivityView(v) => self.set_side_view(v),
            Hit::ExplorerHeader => {}
            Hit::ExplorerRow(i) => self.explorer_press(i, x, y, ctrl, shift),
            Hit::TabClose(i) if self.tabs.get(i).map(|t| t.pinned).unwrap_or(false) => self.set_tab_pinned(i, false),
            Hit::TabClose(i) => self.close_tab(i),
            Hit::BranchesHeader => self.toggle_branches_section(),
            Hit::GraphHeader => self.toggle_graph_section(),
            Hit::ReposHeader => self.toggle_repos_section(),
            Hit::RepoRow(i) => self.repo_row_click(i),
            Hit::RepoMore => self.exec(Cmd::SwitchRepo),
            Hit::PanelMenu => {
                let mut m = Menu::new();
                let items = self.panel_size_menu(&mut m);
                self.show_menu(x, y, items, m);
            }
            Hit::BranchRow(i) => {
                if matches!(self.brows.get(i), Some(BRow::Group { .. })) && !ctrl && !shift {
                    self.toggle_branch_group(i, None);
                } else {
                    self.select_branch_row_ex(i, ctrl, shift);
                }
            }
            Hit::DiffRow(r) => {
                self.focus = Focus::Main;
                let side = match &self.view {
                    MainView::Diff(d) if shift => d.tsel.map(|t| t.side),
                    _ => None,
                };
                let pos = self.diff_pos_at(x, y, side);
                // a triple click selects the line's text on the side clicked
                let now = unsafe { GetMessageTime() } as u32;
                let triple = matches!(self.diff_dbl.take(), Some((t, row)) if row == r && now.wrapping_sub(t) <= unsafe { GetDoubleClickTime() });
                if let (true, false, Some((side, _)), MainView::Diff(d)) = (triple, shift, pos, &mut self.view) {
                    if let Some(len) = d.side_line(r, side).map(|l| l.text.trim_end_matches('\r').chars().count()) {
                        d.tsel = Some(crate::app::TextSel { side, anchor: (r, 0), cur: (r, len) });
                        d.sel = Some((r, r));
                        self.invalidate();
                        return;
                    }
                }
                if let MainView::Diff(d) = &mut self.view {
                    if shift {
                        let a = d.sel.map(|s| s.0).unwrap_or(r);
                        d.sel = Some((a, r));
                    } else {
                        d.sel = Some((r, r));
                    }
                    // Shift extends the text selection; a click starts one on the side clicked
                    d.tsel = match (d.tsel, pos) {
                        (Some(t), Some((_, p))) if shift => Some(crate::app::TextSel { cur: p, ..t }),
                        (_, Some((side, p))) => Some(crate::app::TextSel { side, anchor: p, cur: p }),
                        (t, None) => t,
                    };
                }
                self.drag = Some(Drag::DiffSelect);
            }
            Hit::DiffBlock(b, a) => {
                if b == usize::MAX {
                    let change = match &self.view {
                        MainView::Diff(d) => d.change.clone(),
                        MainView::File(f) => f.change.clone(),
                        _ => None,
                    };
                    if let Some(c) = change {
                        self.file_action(vec![c], a);
                    }
                } else {
                    self.apply_lines(Some(b), a);
                }
            }
            Hit::DiffFold(r) => self.diff_unfold(r),
            Hit::DiffBack => self.go_back(),
            Hit::EditorText => self.editor_click(x, y, shift),
            Hit::CommitFile(i) => self.open_commit_file(i),
            Hit::Conflict(line, w) => self.resolve_conflict(line, w),
            Hit::PickRow(k) => self.accept_overlay(Some(k)),
            Hit::DialogBtn(i) => {
                let last = matches!(&self.overlay, Some(Overlay { kind: OverlayKind::Confirm { buttons, .. } }) if i + 1 == buttons.len());
                if last {
                    self.close_overlay();
                } else {
                    self.accept_overlay(Some(i));
                }
            }
            Hit::ToastClose(i) => {
                if i < self.toasts.len() {
                    self.toasts.remove(i);
                    self.hover_stale = true;
                }
            }
            Hit::ToastOutput => {
                self.toasts.clear();
                self.hover_stale = true;
                if !self.st.output_visible {
                    self.exec(Cmd::ToggleOutput);
                }
            }
            Hit::ToastCode(i) => {
                if let Some(code) = self.toasts.get(i).and_then(|t| t.code.clone()) {
                    self.toast_copy(i, code);
                }
            }
            Hit::ToastLink(i) => {
                if let Some(url) = self.toasts.get(i).and_then(|t| t.link.clone()) {
                    win::shell_open(&url);
                }
            }
            Hit::ToastAct(i, k) => self.toast_action(i, k as usize),
            Hit::ToastBody(_) => {}
            Hit::StatusBranch => self.exec(Cmd::Checkout),
            Hit::StatusSync => self.exec(Cmd::Sync),
            Hit::Recent(i) => {
                if let Some(p) = self.st.recent.get(i).cloned() {
                    self.open_repo(std::path::Path::new(&p));
                    self.layout();
                }
            }
            Hit::PanelTab(i) => {
                if i == 1 {
                    self.show_terminal(true);
                } else {
                    self.st.panel_terminal = false;
                    self.st.save();
                    self.focus = self.side_focus();
                    self.layout();
                }
            }
            Hit::TermTab(i) => {
                self.focus = Focus::Terminal;
                self.term_editor_focus = false;
                self.activate_terminal(i);
            }
            Hit::TermTabKill(i) => self.kill_terminal_at(i),
            // the panel's buttons act on the panel's terminal, never on a terminal tab
            Hit::TermKillPanel => {
                if let Some(i) = self.panel_term() {
                    self.kill_terminal_at(i);
                }
            }
            Hit::TermBody | Hit::EditorTerm => {
                self.focus = Focus::Terminal;
                self.term_editor_focus = hit == Hit::EditorTerm;
                if hit == Hit::TermBody && self.panel_term().is_none() {
                    self.show_terminal(true);
                }
                // an application that tracks the mouse gets the click (Shift+click selects)
                if self.term_mouse_button(x, y, 0, true, shift) {
                    self.invalidate();
                    return;
                }
                if let Some(p) = self.term_pos_at(x, y) {
                    // a triple click selects the line, like VS Code's terminal
                    if !shift && self.term_triple_click(p.0) {
                        return;
                    }
                    if let Some(t) = self.term_mut() {
                        t.sel = Some((p, p));
                    }
                    self.drag = Some(Drag::TermSelect);
                }
            }
            Hit::TermShellMenu => {
                let mut m = Menu::new();
                let current = self.panel_term().map(|i| self.terms[i].shell.name.clone()).unwrap_or_default();
                let mut items: Vec<MenuItem> = self
                    .shells()
                    .into_iter()
                    .map(|sh| {
                        let label = format!("New {} Terminal", sh.name);
                        let checked = sh.name == current;
                        m.check(&label, checked, move |a| a.new_terminal(Some(sh)))
                    })
                    .collect();
                items.push(MenuItem::Sep);
                items.push(m.cmd("New Terminal in Editor Area", Cmd::NewTerminalEditor));
                if crate::term::CLAUDE.find().is_some() {
                    items.push(m.cmd("New Claude Code Session", Cmd::ClaudeNew));
                }
                if crate::term::CODEX.find().is_some() {
                    items.push(m.cmd("New Codex Session", Cmd::CodexNew));
                }
                if crate::term::CURSOR.find().is_some() {
                    items.push(m.cmd("New Cursor Agent Session", Cmd::CursorNew));
                }
                if let Some(i) = self.panel_term() {
                    items.push(m.it("Move Terminal into Editor Area", move |a| a.move_terminal_to_editor(i)));
                }
                items.push(MenuItem::Sep);
                items.push(m.cmd("Select Default Profile...", Cmd::SelectShell));
                items.push(m.cmd("Clear", Cmd::ClearTerminal));
                items.push(m.cmd("Rename...", Cmd::RenameTerminal));
                items.push(m.it("Kill Terminal", |a| {
                    if let Some(i) = a.panel_term() {
                        a.kill_terminal_at(i);
                    }
                }));
                items.push(m.cmd("Open External Terminal", Cmd::OpenTerminal));
                self.show_menu(x, y + self.s(12), items, m);
            }
            Hit::Welcome(k) => match k {
                0 => self.exec(Cmd::OpenFolder),
                1 => self.exec(Cmd::Clone),
                3 => self.exec(Cmd::SwitchRepo),
                _ => self.exec(Cmd::Init),
            },
        }
        self.invalidate();
    }

    pub fn on_lbutton_up(&mut self) {
        unsafe {
            ReleaseCapture();
        }
        let (x, y) = self.mouse;
        self.term_mouse_button(x, y, 0, false, false);
        if let Some(Drag::Sash(..)) = self.drag {
            self.st.save();
        }
        if let Some(Drag::TermSelect) = self.drag {
            if let Some(t) = self.term_mut() {
                if matches!(t.sel, Some((a, b)) if a == b) {
                    t.sel = None;
                }
            }
        }
        if let Some(Drag::Explorer(..)) = self.drag {
            self.drag = None;
            self.explorer_drop();
        }
        // a tab dropped on another editor group, or on the side of one
        if let Some(Drag::Tab(i, _, true)) = self.drag {
            self.drop_tab(i, x, y);
        }
        self.drag = None;
        self.invalidate();
    }

    pub fn on_dblclick(&mut self, x: i32, y: i32, ctrl: bool, shift: bool) {
        self.wrap_update();
        match self.hit_test(x, y) {
            // like VS Code, double-clicking the line between two editor groups sizes them evenly
            Hit::Sash(Sash::Group(_)) => self.even_group_sizes(),
            // like VS Code: the first click opened a preview tab, the double click keeps it open
            Hit::FileRow(_) | Hit::GraphRow(_) | Hit::Tab(_) => self.keep_tab(self.tab_active),
            Hit::ExplorerRow(i) if self.ex.rows.get(i).map(|r| !r.dir).unwrap_or(false) => {
                self.keep_tab(self.tab_active);
                self.focus = Focus::Main;
            }
            Hit::SearchRow(i) if matches!(self.srch.rows.get(i), Some(crate::search::SRow::Match(..))) => self.search_activate(i, true),
            Hit::EditorText => self.editor_dblclick(x, y),
            Hit::DiffRow(_) => self.diff_select_word(x, y),
            Hit::Find(w @ (crate::term_find::TF_PANEL_INPUT | crate::term_find::TF_EDITOR_INPUT)) => self.term_find_dblclick(w, x),
            Hit::CommitFile(i) => {
                self.open_commit_file(i);
                self.keep_tab(self.tab_active);
            }
            Hit::BranchRow(i) if matches!(self.brows.get(i), Some(BRow::Ref(_))) => self.branch_activate(i),
            // an application that tracks the mouse gets the second click too
            Hit::TermBody | Hit::EditorTerm => {
                if !self.term_mouse_button(x, y, 0, true, shift) {
                    self.term_select_word(x, y);
                }
            }
            // a second click on buttons used in quick succession (closing tabs, staging files,
            // stepping through changes); toggles (sections, folders, views), commits and
            // terminal create / kill buttons take one action per double click
            Hit::TabClose(_) | Hit::ToastClose(_) | Hit::FileAct(..) | Hit::DirAct(..) | Hit::GroupAct(..) | Hit::DiffBlock(..) | Hit::Cmd(Cmd::NextChange | Cmd::PrevChange) | Hit::Find(crate::find::F_PREV | crate::find::F_NEXT | crate::find::F_REPLACE) | Hit::Thumb(_) | Hit::HThumb | Hit::HTrack | Hit::Sash(_) => self.on_lbutton_down(x, y, ctrl, shift),
            _ => {}
        }
    }

    pub fn show_menu(&mut self, x: i32, y: i32, items: Vec<MenuItem>, mut m: Menu) {
        let (sx, sy) = win::client_to_screen(self.hwnd, x, y);
        if let Some(id) = win::popup_menu(self.hwnd, sx, sy, &items) {
            if let Some(Some(f)) = m.acts.get_mut(id).map(|x| x.take()) {
                f(self);
            }
        }
        self.invalidate();
    }

    pub fn more_menu(&mut self, x: i32, y: i32) {
        let mut m = Menu::new();
        let has = self.repo.is_some();
        let switch = self.can_switch_repo();
        let s = self.status().cloned().unwrap_or_default();
        let items = vec![
            m.cmd_if("Pull", has, Cmd::Pull),
            m.cmd_if("Push", has, Cmd::Push),
            m.cmd("Clone", Cmd::Clone),
            m.cmd_if("Switch Repository...", switch, Cmd::SwitchRepo),
            m.cmd_if("Checkout to...", has, Cmd::Checkout),
            m.cmd_if("Fetch", has, Cmd::Fetch),
            MenuItem::Sep,
            sub("Commit", vec![
                m.cmd("Commit", Cmd::Commit),
                m.cmd("Commit All", Cmd::CommitAll),
                m.cmd("Undo Last Commit", Cmd::UndoCommit),
                m.cmd_if("Abort Rebase", s.rebasing, Cmd::RebaseAbort),
                m.cmd_if("Abort Merge", s.merging, Cmd::MergeAbort),
                MenuItem::Sep,
                m.cmd("Commit (Amend)", Cmd::CommitAmend),
                m.cmd("Commit & Push", Cmd::CommitPush),
                m.cmd("Commit & Sync", Cmd::CommitSync),
                MenuItem::Sep,
                m.cmd("Commit (Signed Off)", Cmd::CommitSignedOff),
                m.cmd("Commit All (Signed Off)", Cmd::CommitAllSignedOff),
                m.cmd("Commit (No Verify)", Cmd::CommitNoVerify),
                m.cmd("Commit Empty", Cmd::CommitEmpty),
            ]),
            sub("Changes", vec![m.cmd("Stage All Changes", Cmd::StageAll), m.cmd("Unstage All Changes", Cmd::UnstageAll), m.cmd("Discard All Changes", Cmd::DiscardAll)]),
            sub("Pull, Push", vec![
                m.cmd("Sync", Cmd::Sync),
                MenuItem::Sep,
                m.cmd("Pull", Cmd::Pull),
                m.cmd("Pull (Rebase)", Cmd::PullRebase),
                MenuItem::Sep,
                m.cmd("Push", Cmd::Push),
                m.cmd("Push (Force With Lease)", Cmd::PushForce),
                m.cmd("Push Tags", Cmd::PushTags),
                MenuItem::Sep,
                m.cmd("Fetch", Cmd::Fetch),
                m.cmd("Fetch (Prune)", Cmd::FetchPrune),
                m.cmd("Fetch From All Remotes", Cmd::FetchAll),
            ]),
            sub("Branch", vec![
                m.cmd("Merge...", Cmd::Merge),
                m.cmd("Rebase Branch...", Cmd::Rebase),
                MenuItem::Sep,
                m.cmd("Create Branch...", Cmd::Branch),
                m.cmd("Create Branch From...", Cmd::BranchFrom),
                MenuItem::Sep,
                m.cmd("Rename Branch...", Cmd::RenameBranch),
                m.cmd("Delete Branch...", Cmd::DeleteBranch),
                m.cmd("Delete Branches With Gone Remotes...", Cmd::DeleteGoneBranches),
                MenuItem::Sep,
                m.cmd("Publish Branch...", Cmd::Publish),
            ]),
            sub("Remote", vec![m.cmd("Add Remote...", Cmd::AddRemote), m.cmd("Remove Remote", Cmd::RemoveRemote)]),
            sub("Stash", vec![
                m.cmd("Stash", Cmd::Stash),
                m.cmd("Stash (Include Untracked)", Cmd::StashUntracked),
                m.cmd("Stash Staged", Cmd::StashStaged),
                MenuItem::Sep,
                m.cmd("Apply Stash...", Cmd::StashApply),
                m.cmd("Pop Latest Stash", Cmd::StashPop),
                m.cmd("Pop Stash...", Cmd::StashPopPick),
                MenuItem::Sep,
                m.cmd("Drop Stash...", Cmd::StashDrop),
                m.cmd("View Stash...", Cmd::StashView),
            ]),
            sub("Tags", vec![m.cmd("Create Tag", Cmd::TagCreate), m.cmd("Delete Tag", Cmd::TagDelete)]),
            MenuItem::Sep,
            m.cmd("Open Folder...", Cmd::OpenFolder),
            m.cmd("Open Recent...", Cmd::OpenRecent),
            m.cmd("New Window", Cmd::NewWindow),
            m.cmd_if("Open in File Explorer", has, Cmd::OpenExplorer),
            m.cmd_if("Open Terminal", has, Cmd::OpenTerminal),
            MenuItem::Sep,
            m.check_cmd("View as Tree", self.st.tree_view, Cmd::ToggleTreeView),
            m.check_cmd("Show Output", self.st.output_visible, Cmd::ToggleOutput),
            m.check_cmd("Dark Theme", self.st.dark, Cmd::ToggleTheme),
            m.cmd(if self.st.sidebar_right { "Move Primary Side Bar Left" } else { "Move Primary Side Bar Right" }, Cmd::ToggleSidebarPos),
            m.cmd("Hide Primary Side Bar", Cmd::ToggleSidebar),
            m.cmd("Show All Commands...", Cmd::Palette),
        ];
        let _ = y;
        self.show_menu(x, self.l.title.bottom, items, m);
    }

    /// True when `x`, `y` is over another editor group than the one in `App`: a button pressed
    /// elsewhere and released there must not act on this group's tab or view with the index or
    /// position of the other group's (the press is what activates a group).
    fn over_other_group(&self, x: i32, y: i32) -> bool {
        self.group_at(x, y).is_some_and(|k| k != self.grp.cur)
    }

    /// Middle click closes a tab.
    pub fn on_mbutton_up(&mut self, x: i32, y: i32) {
        if self.over_other_group(x, y) {
            return;
        }
        if let Hit::Tab(i) | Hit::TabClose(i) = self.hit_test(x, y) {
            // hits are from the last paint: a tab closed since may be gone
            if self.tabs.get(i).is_some_and(|t| !t.pinned) {
                self.close_tab(i);
            }
        }
    }

    /// Opens the context menu of the focused list's selected row when it is in view (its
    /// rectangle comes from the last paint). False when there is none.
    fn context_menu_key(&mut self) -> bool {
        let (focus_row, graph, branch, explorer, search) = (self.focus_row, self.graph_sel, self.branch_sel_index(), self.ex.sel_index(), self.srch.sel);
        let want = |h: &Hit| match (self.focus, h) {
            (Focus::Changes, Hit::FileRow(i) | Hit::DirRow(i)) => focus_row == Some(*i),
            (Focus::Graph, Hit::GraphRow(i)) => graph == Some(*i),
            (Focus::Branches, Hit::BranchRow(i)) => branch == Some(*i),
            (Focus::Explorer, Hit::ExplorerRow(i)) => explorer == Some(*i),
            (Focus::Search, Hit::SearchRow(i)) => search == Some(*i),
            _ => false,
        };
        if let Some(r) = self.hits.iter().find(|(_, h)| want(h)).map(|(r, _)| *r) {
            self.on_rbutton_up(r.left + self.s(40), (r.top + r.bottom) / 2);
            return true;
        }
        if self.focus != Focus::Main || self.in_other_group() {
            return false;
        }
        // the editor: its menu under the caret
        if let Some((x, y)) = self.editor_caret_point() {
            self.on_rbutton_up(x, y);
            return true;
        }
        // a read-only file view (a file with merge conflicts): its menu on the selection's row
        // when it is in view, else at the top of the view; the selection stays
        if let MainView::File(f) = &self.view {
            let body = self.l.main_body;
            let lh = self.line_h();
            let row = f.row_of_line(f.ed.cur.0.min(f.lines.len().saturating_sub(1)));
            let y = body.top + self.s(4) + crate::wrap::vrow(self.wrap_map(), row) as i32 * lh - self.scroll[Area::Main as usize] + lh / 2;
            let y = if y >= body.top && y < body.bottom { y } else { body.top + self.s(4) + lh / 2 };
            let x = body.left + self.gutter_w(f.lines.len()) + self.s(40);
            let mut m = Menu::new();
            let items = self.editor_menu(&mut m);
            self.show_menu(x, y, items, m);
            return true;
        }
        // the diff viewer: its menu on the selected row (or the first in view)
        let MainView::Diff(d) = &self.view else { return false };
        let row = d.sel.map(|(_, b)| b);
        let r = self.hits.iter().find(|(_, h)| matches!((h, row), (Hit::DiffRow(i), Some(r)) if *i == r)).or_else(|| self.hits.iter().find(|(_, h)| matches!(h, Hit::DiffRow(_))));
        let Some(r) = r.map(|(r, _)| *r) else { return false };
        self.on_rbutton_up(r.left + self.s(40), (r.top + r.bottom) / 2);
        true
    }

    pub fn on_rbutton_up(&mut self, x: i32, y: i32) {
        self.hide_tip();
        // behind a dialog or picker nothing has a menu: one of its actions could open another
        // dialog in place of this one, whose answer would then be lost
        if self.overlay.is_some() || self.over_other_group(x, y) {
            return;
        }
        self.wrap_update();
        let hit = self.hit_test(x, y);
        if hit == Hit::TermBody || hit == Hit::EditorTerm {
            // Windows Terminal behavior: copy the selection, otherwise paste
            self.focus = Focus::Terminal;
            self.term_editor_focus = hit == Hit::EditorTerm;
            if !self.term_copy() {
                self.term_paste();
            }
            return;
        }
        let mut m = Menu::new();
        let o = self.l.output;
        if self.st.output_visible && contains(&rect(o.left, o.top, o.right, o.top + self.s(35)), x, y) {
            let items = self.panel_size_menu(&mut m);
            self.show_menu(x, y, items, m);
            return;
        }
        // like VS Code: right-click the activity bar or the side bar title to move the side bar
        if contains(&self.l.activity, x, y) || contains(&self.l.title, x, y) {
            let items = vec![
                m.cmd(if self.st.sidebar_right { "Move Primary Side Bar Left" } else { "Move Primary Side Bar Right" }, Cmd::ToggleSidebarPos),
                m.cmd(if self.st.sidebar_visible { "Hide Primary Side Bar" } else { "Show Primary Side Bar" }, Cmd::ToggleSidebar),
            ];
            self.show_menu(x, y, items, m);
            return;
        }
        if contains(&self.l.branches_header, x, y) || contains(&self.l.branches, x, y) {
            if self.repo.is_none() {
                return;
            }
            let i = match hit {
                Hit::BranchRow(i) => {
                    // right-clicking a selected row keeps the multi-selection (its menu acts on all)
                    if !self.branch_row_selected(i) {
                        self.select_branch_row(i);
                    } else {
                        self.branch_sel = self.brow_key(i);
                        self.focus = Focus::Branches;
                    }
                    i
                }
                _ => usize::MAX,
            };
            let items = self.branch_menu(i, &mut m);
            self.show_menu(x, y, items, m);
            return;
        }
        if let Hit::Tab(i) | Hit::TabClose(i) = hit {
            let items = self.tab_menu(i, &mut m);
            self.show_menu(x, y, items, m);
            return;
        }
        if hit == Hit::EditorText {
            self.focus = Focus::Main;
            // like VS Code, a right click outside the selection moves the caret there
            if let Some(p) = self.editor_pos_at(x, y) {
                if let MainView::File(f) = &mut self.view {
                    if !f.sel().is_some_and(|(a, b)| p >= a && p <= b) {
                        f.move_to(p, false);
                    }
                }
            }
            let items = self.editor_menu(&mut m);
            self.show_menu(x, y, items, m);
            return;
        }
        if let Hit::SearchRow(i) | Hit::SearchAct(i, _) = hit {
            let items = self.search_menu(i, &mut m);
            self.show_menu(x, y, items, m);
            return;
        }
        if self.folder().is_some() && (contains(&self.l.explorer, x, y) || contains(&self.l.explorer_header, x, y)) {
            let i = match hit {
                Hit::ExplorerRow(i) => {
                    // right-clicking a selected row keeps the multi-selection (its menu acts on all)
                    if self.ex.in_multi(i) {
                        self.ex.sel = Some(self.ex.rows[i].path.clone());
                        self.focus = Focus::Explorer;
                    } else {
                        self.explorer_select(i);
                    }
                    i
                }
                _ => usize::MAX,
            };
            let items = self.explorer_menu(i, &mut m);
            self.show_menu(x, y, items, m);
            return;
        }
        let items: Vec<MenuItem> = match hit {
            Hit::FileRow(i) | Hit::FileAct(i, _) => {
                if let Some(f) = self.crows.get(i).copied().and_then(|c| if let CRow::File(fi) = c { self.file(fi).cloned() } else { None }) {
                    let key = (group_id(f.group), f.path.clone());
                    if !self.sel.contains(&key) {
                        self.select_file_row(i, false, false);
                    }
                }
                let files = self.selected_files(Some(i));
                if files.is_empty() {
                    return;
                }
                let Some(root) = self.root() else { return };
                let first = files[0].clone();
                let group = first.group;
                // a Windows path (git's paths use '/'), for File Explorer and the clipboard
                let abs = root.join(&first.path).display().to_string().replace('/', "\\");
                let rel = first.path.clone();
                let (f0, f1, f2, f3, f4, f5) = (files.clone(), files.clone(), files.clone(), files.clone(), files.clone(), files.clone());
                let mut v = vec![
                    m.it_if("Open Changes\tEnter", files.len() == 1, move |a| a.open_change(first, true)),
                    m.it("Open File", move |a| a.file_action(f1, 3)),
                    m.it("Open with Default App", move |a| a.file_action(f0, 4)),
                    MenuItem::Sep,
                ];
                match group {
                    Group::Staged => v.push(m.it("Unstage Changes", move |a| a.unstage(f2))),
                    Group::Merge => v.push(m.it("Stage Changes (Mark Resolved)", move |a| a.stage(f2))),
                    Group::Changes | Group::Untracked => {
                        v.push(m.it("Stage Changes", move |a| a.stage(f2)));
                        v.push(m.it("Discard Changes\tDel", move |a| a.discard(f3)));
                    }
                }
                if group == Group::Merge {
                    let (o1, o2) = (f4.clone(), f4.clone());
                    v.push(m.it("Accept All Current (Ours)", move |a| a.checkout_side(o1, "--ours")));
                    v.push(m.it("Accept All Incoming (Theirs)", move |a| a.checkout_side(o2, "--theirs")));
                }
                v.push(MenuItem::Sep);
                if files.iter().any(|f| f.kind == Kind::Untracked) {
                    v.push(m.it("Add to .gitignore", move |a| a.add_to_gitignore(f5)));
                }
                let (abs2, abs3) = (abs.clone(), abs.clone());
                v.push(m.it("Reveal in File Explorer", move |_| win::reveal(&abs2)));
                v.push(m.it("Copy Path", move |a| win::set_clipboard(a.hwnd, &abs3)));
                v.push(m.it("Copy Relative Path", move |a| win::set_clipboard(a.hwnd, &rel)));
                v
            }
            Hit::TermTab(i) | Hit::TermTabKill(i) => {
                self.activate_terminal(i);
                vec![
                    m.it("Rename...", move |a| a.rename_terminal(i)),
                    m.it("Move into Editor Area", move |a| a.move_terminal_to_editor(i)),
                    m.it("Kill Terminal", move |a| a.kill_terminal_at(i)),
                    MenuItem::Sep,
                    m.cmd("New Terminal", Cmd::NewTerminal),
                    m.cmd("New Terminal in Editor Area", Cmd::NewTerminalEditor),
                ]
            }
            Hit::DirRow(i) | Hit::DirAct(i, _) => {
                let Some(CRow::Dir(d)) = self.crows.get(i).copied() else { return };
                let Some(dr) = self.cdirs.get(d).cloned() else { return };
                let Some(root) = self.root() else { return };
                self.focus_row = Some(i);
                let files = self.dir_files(d);
                let (f1, f2) = (files.clone(), files);
                let abs = root.join(&dr.path).display().to_string().replace('/', "\\");
                let (abs2, rel) = (abs.clone(), dr.path.clone());
                let mut v = Vec::new();
                match dr.group {
                    Group::Staged => v.push(m.it("Unstage Changes", move |a| a.unstage(f1))),
                    Group::Merge => v.push(m.it("Stage Changes (Mark Resolved)", move |a| a.stage(f1))),
                    Group::Changes | Group::Untracked => {
                        v.push(m.it("Stage Changes", move |a| a.stage(f1)));
                        v.push(m.it("Discard Changes", move |a| a.discard(f2)));
                    }
                }
                v.push(MenuItem::Sep);
                v.push(m.it("Reveal in File Explorer", move |_| win::reveal(&abs)));
                v.push(m.it("Copy Path", move |a| win::set_clipboard(a.hwnd, &abs2)));
                v.push(m.it("Copy Relative Path", move |a| win::set_clipboard(a.hwnd, &rel)));
                v.push(MenuItem::Sep);
                v.push(m.check_cmd("View as Tree", true, Cmd::ToggleTreeView));
                v
            }
            Hit::GroupRow(i) | Hit::GroupAct(i, _) => match self.crows.get(i) {
                Some(CRow::Group(Group::Staged)) => vec![m.cmd("Unstage All Changes", Cmd::UnstageAll), m.cmd("Commit Staged", Cmd::Commit)],
                Some(CRow::Group(Group::Changes)) => vec![m.cmd("Stage All Changes", Cmd::StageAll), m.cmd("Discard All Changes", Cmd::DiscardAll), MenuItem::Sep, m.cmd("Stash All Changes", Cmd::StashUntracked)],
                Some(CRow::Group(Group::Untracked)) => vec![m.cmd("Stage All Untracked Changes", Cmd::StageAllUntracked), m.cmd("Discard All Untracked Changes", Cmd::DiscardAllUntracked)],
                Some(CRow::Group(Group::Merge)) => {
                    let mut v = vec![m.it("Stage All Merge Changes", |a| {
                        let files = a.status().map(|s| s.files.iter().filter(|f| f.group == Group::Merge).cloned().collect()).unwrap_or_default();
                        a.stage(files);
                    })];
                    // conflicts can also come from a stash pop, with nothing to abort
                    if let Some((what, _)) = self.status().and_then(crate::app::op_in_progress) {
                        v.push(m.cmd(&format!("Abort {what}"), Cmd::MergeAbort));
                    }
                    v
                }
                _ => return,
            },
            Hit::GraphRow(i) => {
                let Some(c) = self.commits.get(i).cloned() else { return };
                self.graph_sel = Some(i);
                if crate::history::is_synthetic(&c) {
                    let v = self.change_node_menu(c, &mut m);
                    self.show_menu(x, y, v, m);
                    return;
                }
                let head = self.status().and_then(|s| s.head.clone());
                let branch = self.status().and_then(|s| s.branch.clone());
                let has_remotes = self.status().is_some_and(|s| !s.remotes.is_empty());
                let (h1, h2, h3, h4, h5, h6) = (c.hash.clone(), c.hash.clone(), c.hash.clone(), c.hash.clone(), c.hash.clone(), c.hash.clone());
                let msg = c.message.clone();
                let c2 = c.clone();
                let mut v = vec![m.it("Open Changes\tEnter", move |a| a.open_commit(c2, None, true)), MenuItem::Sep];
                for d in c.refs.iter().filter(|d| d.kind == RefKind::Head && Some(&d.name) != branch.as_ref()) {
                    let n = d.name.clone();
                    v.push(m.it(&format!("Checkout {}", d.name), move |a| a.checkout(format!("H:{n}"))));
                }
                v.push(m.it("Checkout (Detached)", move |a| a.checkout(format!("D:{h1}"))));
                v.push(MenuItem::Sep);
                v.push(m.it("Create Branch...", move |a| a.create_branch(Some(h2))));
                v.push(m.it("Create Tag...", move |a| a.create_tag(Some(h3))));
                for d in c.refs.iter().filter(|d| d.kind == RefKind::Tag) {
                    let n = d.name.clone();
                    v.push(m.it(&format!("Delete Tag {}", d.name), move |a| a.git_op("Delete Tag", vec!["tag".into(), "-d".into(), n])));
                    let n = d.name.clone();
                    v.push(m.it_if(&format!("Delete Remote Tag {}...", d.name), has_remotes, move |a| a.delete_remote_tags(vec![n])));
                }
                for d in c.refs.iter().filter(|d| d.kind == RefKind::Head && Some(&d.name) != branch.as_ref()) {
                    let n1 = crate::branches::ref_arg(self.repo.as_ref().map(|r| r.refs.as_slice()).unwrap_or(&[]), RefKind::Head, &d.name);
                    let n2 = d.name.clone();
                    v.push(m.it(&format!("Merge {} into Current Branch", d.name), move |a| a.git_op("Merge", vec!["merge".into(), n1])));
                    v.push(m.it(&format!("Delete Branch {}", d.name), move |a| a.delete_branch(Some(n2))));
                }
                v.push(MenuItem::Sep);
                // a merge commit needs the parent to diff against: the first one, like VS Code
                let merge = c.parents.len() > 1;
                let mainline = |mut args: Vec<String>, h: String| {
                    if merge {
                        args.extend(["-m".into(), "1".into()]);
                    }
                    args.push(h);
                    args
                };
                let (pick, revert) = (mainline(vec!["cherry-pick".into()], h4), mainline(vec!["revert".into(), "--no-edit".into()], h5));
                v.push(m.it_if("Cherry Pick", Some(&c.hash) != head.as_ref(), move |a| a.git_op("Cherry Pick", pick)));
                v.push(m.it("Revert Commit", move |a| a.git_op("Revert", revert)));
                let (h7, short) = (c.hash.clone(), c.hash[..8.min(c.hash.len())].to_string());
                self.compare_menu_items(&mut m, &mut v, h7, short, false);
                v.push(MenuItem::Sep);
                v.push(m.it("Copy Commit ID", move |a| win::set_clipboard(a.hwnd, &h6)));
                v.push(m.it("Copy Commit Message", move |a| win::set_clipboard(a.hwnd, &msg)));
                v
            }
            Hit::DiffRow(_) | Hit::DiffBlock(..) => {
                let MainView::Diff(d) = &self.view else { return };
                let kind = d.kind;
                // with whitespace changes hidden, lines can't be staged or reverted
                let has_sel = d.sel.is_some() && !d.ws;
                let mut v = Vec::new();
                match kind {
                    DiffKind::WorkingTree | DiffKind::Untracked => {
                        v.push(m.it_if("Stage Selected Lines\tS", has_sel, |a| a.apply_lines(None, 0)));
                        if kind == DiffKind::WorkingTree {
                            v.push(m.it_if("Revert Selected Lines", has_sel, |a| a.apply_lines(None, 2)));
                        }
                    }
                    DiffKind::Index => v.push(m.it_if("Unstage Selected Lines\tU", has_sel, |a| a.apply_lines(None, 1))),
                    DiffKind::Commit => {}
                }
                v.push(MenuItem::Sep);
                v.push(m.it_if("Copy\tCtrl+C", has_sel, |a| a.copy_diff_selection()));
                v.push(m.check_cmd("Inline View", self.st.inline_diff, Cmd::ToggleInline));
                v.push(m.check_cmd("Collapse Unchanged Regions", self.st.compact_diff, Cmd::ToggleCompact));
                v.push(m.check_cmd("Ignore Trim Whitespace", self.st.ignore_trim_ws, Cmd::ToggleIgnoreWs));
                v.push(m.check_cmd("Word Wrap", self.st.word_wrap, Cmd::ToggleWordWrap));
                v.push(MenuItem::Sep);
                v.push(m.cmd("Go to Next Change", Cmd::NextChange));
                v.push(m.cmd("Go to Previous Change", Cmd::PrevChange));
                v
            }
            _ => return,
        };
        self.show_menu(x, y, items, m);
    }

    pub fn checkout_side(&mut self, files: Vec<git::FileChange>, side: &'static str) {
        let files: Vec<(String, String)> = files.iter().map(|f| (f.path.clone(), f.xy.clone())).collect();
        self.op("Resolve", move |root| crate::app::accept_all(root, &files, side), None, None);
    }

    /// How far the diff scrolls sideways: until its longest line is in view, roughly (the
    /// line-number gutter is estimated). Other views (the editor) are not limited here.
    fn diff_hscroll_max(&self) -> i32 {
        if self.wrapping() {
            return 0;
        }
        let width = rw(&self.l.main_body) - self.s(12);
        let (cols, pane) = match &self.view {
            MainView::Diff(d) => (d.max_cols, if d.inline { width } else { width / 2 } - self.s(80)),
            // the longest line (tabs count as up to 4 columns), next to the line numbers; worked
            // out once per version of the text
            MainView::File(f) => {
                let (uid, ver, cols) = self.file_cols.get();
                let cols = if uid == f.ed.uid.0 && ver == f.ed.version { cols } else { f.lines.iter().map(|l| l.chars().count() + l.matches('\t').count() * 3).max().unwrap_or(0) };
                self.file_cols.set((f.ed.uid.0, f.ed.version, cols));
                (cols, width - self.s(80))
            }
            _ => return 0,
        };
        (cols as i32 * self.fonts.mono_w - pane + self.fonts.mono_w * 4).max(0)
    }

    /// Side and (row, char column) of the diff text at `x`, `y`; `side` picks the side
    /// instead of the one under the pointer (a drag stays on the side it started on).
    pub fn diff_pos_at(&self, x: i32, y: i32, side: Option<u8>) -> Option<(u8, (usize, usize))> {
        let MainView::Diff(d) = &self.view else { return None };
        if d.rows.is_empty() {
            return None;
        }
        let body = self.l.main_body;
        let (lh, mw) = (self.line_h().max(1), self.fonts.mono_w.max(1));
        let inline = self.st.inline_diff;
        let num_w = self.diff_num_w(d);
        let width = rw(&body) - self.s(12);
        let side = if inline { 0 } else { side.unwrap_or(if x >= body.left + width / 2 { 1 } else { 0 }) };
        let v = ((y - body.top - self.s(4) + self.scroll[Area::Main as usize]).max(0) / lh) as usize;
        let wm = self.wrap_map();
        let (row, sub) = crate::wrap::row_at(wm, v);
        let row = row.min(d.rows.len() - 1);
        // as painted: the side's left edge, its line numbers, the +/- marker
        let side_x = if side == 1 { body.left + width / 2 } else { body.left };
        let tx = side_x + if inline { num_w * 2 } else { num_w } + mw + self.s(6) - self.hscroll;
        let half = ((x - tx).max(0) * 2 / mw) as usize;
        let cols = if wm.is_some() { self.wrap_cols() } else { None };
        let col = match d.side_line(row, side) {
            Some(l) if cols.is_some() => {
                let t = l.text.trim_end_matches('\r');
                let segs = crate::wrap::segments(t, cols);
                crate::wrap::col_in_seg(t, &segs, sub.min(segs.len() - 1), half)
            }
            Some(l) => crate::editor::col_at_vcol(l.text.trim_end_matches('\r'), half),
            None => 0,
        };
        Some((side, (row, col)))
    }

    /// Double click in a diff: selects the word under the pointer on that side.
    fn diff_select_word(&mut self, x: i32, y: i32) {
        let Some((side, (row, col))) = self.diff_pos_at(x, y, None) else { return };
        let MainView::Diff(d) = &mut self.view else { return };
        let Some(l) = d.side_line(row, side) else { return };
        let chars: Vec<char> = l.text.trim_end_matches('\r').chars().collect();
        if chars.is_empty() {
            return;
        }
        let at = col.min(chars.len() - 1);
        let c = crate::editor::class(chars[at]);
        let (mut s, mut e) = (at, at + 1);
        while s > 0 && crate::editor::class(chars[s - 1]) == c {
            s -= 1;
        }
        while e < chars.len() && crate::editor::class(chars[e]) == c {
            e += 1;
        }
        d.tsel = Some(crate::app::TextSel { side, anchor: (row, s), cur: (row, e) });
        d.sel = Some((row, row));
        self.diff_dbl = Some((unsafe { GetMessageTime() } as u32, row));
        self.drag = None;
        self.invalidate();
    }

    pub fn copy_diff_selection(&mut self) {
        let MainView::Diff(d) = &self.view else { return };
        // text selected on one side is copied as it is
        if let Some(t) = d.selected_text() {
            win::set_clipboard(self.hwnd, &t);
            return;
        }
        let Some((a, b)) = d.sel else { return };
        let mut out = String::new();
        let rows = || d.rows.iter().take(a.max(b) + 1).skip(a.min(b)).filter_map(|r| r.right.or(r.left));
        // like VS Code, copy the modified text: deleted lines only when nothing else is selected
        let only_del = rows().all(|(hi, li)| d.fd.hunks[hi].lines[li].kind == LK::Del);
        for (hi, li) in rows() {
            let l = &d.fd.hunks[hi].lines[li];
            if l.kind != LK::Del || only_del {
                out.push_str(l.text.trim_end_matches('\r'));
                out.push_str("\r\n");
            }
        }
        win::set_clipboard(self.hwnd, &out);
    }

    // ------------------------------------------------------------- keyboard

    /// Global shortcuts (handled for the main window and the edit controls).
    pub fn global_key(&mut self, vk: u16, ctrl: bool, shift: bool) -> bool {
        let alt = unsafe { (GetKeyState(0x12) as u16 & 0x8000) != 0 };
        // in the commit box Ctrl+F / Ctrl+H stay the box's (Ctrl+H is a backspace)
        let find_ok = unsafe { GetFocus() } != self.commit_edit;
        let c = match (vk, ctrl, shift) {
            (0xC0, true, false) if alt => Some(Cmd::NewTerminal),          // Ctrl+Alt+`
            (0x50, true, true) | (0x70, false, false) => Some(Cmd::Palette), // Ctrl+Shift+P, F1
            (0x74, false, false) => Some(Cmd::Refresh),                      // F5
            (0x4A, true, false) => Some(Cmd::ToggleOutput),                  // Ctrl+J
            (0x4F, true, false) => Some(Cmd::OpenFolder),                    // Ctrl+O
            (0x52, true, false) => Some(Cmd::OpenRecent),                    // Ctrl+R
            (0x4E, true, true) => Some(Cmd::NewWindow),                      // Ctrl+Shift+N
            (0x47, true, true) => Some(Cmd::FocusCommit),                    // Ctrl+Shift+G
            (0x43, true, true) => Some(Cmd::OpenTerminal),                   // Ctrl+Shift+C
            (0x41, true, true) => Some(Cmd::ClaudeNew),                      // Ctrl+Shift+A
            (0x4F, true, true) => Some(Cmd::CodexNew),                       // Ctrl+Shift+O
            (0x55, true, true) => Some(Cmd::CursorNew),                      // Ctrl+Shift+U
            (0xC0, true, false) => Some(Cmd::ToggleTerminal),                // Ctrl+`
            (0x4D, true, true) => Some(Cmd::TogglePanelMax),                 // Ctrl+Shift+M
            (0x42, true, false) => Some(Cmd::ToggleSidebar),                 // Ctrl+B
            (0x45, true, true) => Some(Cmd::ShowExplorer),                   // Ctrl+Shift+E
            (0x46, true, true) => Some(Cmd::FindInFiles),                    // Ctrl+Shift+F
            (0x48, true, true) => Some(Cmd::ReplaceInFiles),                 // Ctrl+Shift+H
            (0x50, true, false) | (0x45, true, false) => Some(Cmd::GotoFile), // Ctrl+P, Ctrl+E
            (0x47, true, false) => Some(Cmd::GotoLine),                      // Ctrl+G
            (0x46, true, false) if find_ok => Some(Cmd::Find),               // Ctrl+F
            (0x48, true, false) if find_ok => Some(Cmd::Replace),            // Ctrl+H
            (0x72, false, false) => Some(Cmd::FindNext),                     // F3
            (0x72, false, true) => Some(Cmd::FindPrev),                      // Shift+F3
            (0x72, true, false) => Some(Cmd::FindNextSel),                   // Ctrl+F3
            (0x72, true, true) => Some(Cmd::FindPrevSel),                    // Ctrl+Shift+F3
            (0x53, true, false) => Some(Cmd::Save),                          // Ctrl+S
            (0x57, true, false) | (0x73, true, false) => Some(Cmd::CloseEditor), // Ctrl+W, Ctrl+F4
            (0x57, true, true) => Some(Cmd::CloseAllEditors),                // Ctrl+Shift+W
            (0x22, true, false) => Some(Cmd::NextEditor),                    // Ctrl+PageDown
            (0x21, true, false) => Some(Cmd::PrevEditor),                    // Ctrl+PageUp
            (0x09, true, false) => Some(Cmd::QuickOpenRecentEditor),         // Ctrl+Tab
            (0x09, true, true) => Some(Cmd::QuickOpenLeastRecentEditor),     // Ctrl+Shift+Tab
            (0x54, true, true) => Some(Cmd::ReopenClosedEditor),             // Ctrl+Shift+T
            (0xC0, true, true) => Some(Cmd::ToggleEditorTerminal),           // Ctrl+Shift+`
            (0xDC, true, false) if !alt => Some(Cmd::SplitEditor),            // Ctrl+\
            (0x31, true, false) if !alt => Some(Cmd::FocusGroup1),            // Ctrl+1
            (0x32, true, false) if !alt => Some(Cmd::FocusGroup2),            // Ctrl+2
            (0x33, true, false) if !alt => Some(Cmd::FocusGroup3),            // Ctrl+3
            (0x34, true, false) if !alt => Some(Cmd::FocusGroup4),            // Ctrl+4
            (0x25, true, false) if alt => Some(Cmd::MoveEditorLeft),          // Ctrl+Alt+Left
            (0x27, true, false) if alt => Some(Cmd::MoveEditorRight),         // Ctrl+Alt+Right
            (0x75, false, false) => Some(Cmd::FocusNextPart),                // F6
            (0x75, false, true) => Some(Cmd::FocusPrevPart),                 // Shift+F6
            (0x76, false, false) => Some(Cmd::NextChange),                   // F7
            (0x76, false, true) => Some(Cmd::PrevChange),
            // Ctrl+Alt+Enter is Replace All (in the find widget and the Search view), never Commit
            (0x0D, true, _) if alt => {
                if self.focus == Focus::Search {
                    self.search_replace(None);
                }
                return self.focus == Focus::Search;
            }
            (0x0D, true, _) => Some(if shift { Cmd::CommitAll } else { Cmd::Commit }),
            // Ctrl+= / Ctrl+- / Ctrl+0: zoom
            _ => crate::nav::zoom_key(vk, ctrl, alt),
        };
        if let Some(c) = c {
            self.exec(c);
            return true;
        }
        false
    }

    pub fn overlay_key(&mut self, vk: u16) -> bool {
        // PageUp / PageDown move by the rows in view, like VS Code
        let page = (self.pick_visible_rows().max(2) - 1) as usize;
        let shift = unsafe { (GetKeyState(0x10) as u16 & 0x8000) != 0 };
        let Some(ov) = &mut self.overlay else { return false };
        match &mut ov.kind {
            OverlayKind::Pick { filtered, sel, .. } => {
                let n = filtered.len();
                match vk {
                    0x26 => {
                        if n > 0 {
                            *sel = (*sel + n - 1) % n;
                        }
                    }
                    0x28 => {
                        if n > 0 {
                            *sel = (*sel + 1) % n;
                        }
                    }
                    0x21 => *sel = sel.saturating_sub(page),
                    0x22 => *sel = (*sel + page).min(n.saturating_sub(1)),
                    0x0D => {
                        self.accept_overlay(None);
                        return true;
                    }
                    0x1B => {
                        self.close_overlay();
                        return true;
                    }
                    _ => return false,
                }
                let s = *sel;
                self.reveal_row(Area::Pick, s);
                self.invalidate();
                true
            }
            OverlayKind::Input { .. } => match vk {
                0x0D => {
                    self.accept_overlay(None);
                    true
                }
                0x1B => {
                    self.close_overlay();
                    true
                }
                _ => false,
            },
            OverlayKind::Confirm { buttons, sel, .. } => {
                let n = buttons.len();
                match vk {
                    0x09 if shift => *sel = (*sel + n - 1) % n,
                    0x25 | 0x26 => *sel = (*sel + n - 1) % n,
                    0x27 | 0x28 | 0x09 => *sel = (*sel + 1) % n,
                    0x0D | 0x20 => {
                        if *sel + 1 == n {
                            self.close_overlay();
                        } else {
                            self.accept_overlay(None);
                        }
                        return true;
                    }
                    0x1B => {
                        self.close_overlay();
                        return true;
                    }
                    _ => return false,
                }
                self.invalidate();
                true
            }
        }
    }

    pub fn on_key(&mut self, vk: u16, ctrl: bool, shift: bool) {
        self.hide_tip();
        if self.overlay.is_some() {
            self.overlay_key(vk);
            return;
        }
        // Shift+F10 / the Menu key: the context menu of the focused row, like VS Code
        if (vk == 0x79 && shift || vk == 0x5D) && !self.term_has_focus() && self.context_menu_key() {
            return;
        }
        if self.term_has_focus() {
            let alt = unsafe { (GetKeyState(0x12) as u16 & 0x8000) != 0 };
            self.term_key(vk, ctrl, shift, alt);
            return;
        }
        let alt = unsafe { (GetKeyState(0x12) as u16 & 0x8000) != 0 };
        // Ctrl+Alt+Left / Right move the editor between groups, before the editor reads them
        // as Ctrl+Left / Right
        if ctrl && alt && matches!(vk, 0x25 | 0x27) && self.global_key(vk, ctrl, shift) {
            return;
        }
        if self.find_view_key(vk, ctrl, shift, alt) {
            return;
        }
        if self.editor_focused() && self.editor_key(vk, ctrl, shift) {
            return;
        }
        if self.global_key(vk, ctrl, shift) {
            return;
        }
        match vk {
            // visual order, skipping collapsed sections, the commit box and the Search view's
            // boxes included; Shift+Tab goes backwards
            0x09 => self.focus_cycle(shift),
            _ => match self.focus {
                Focus::Changes => self.changes_key(vk, ctrl, shift),
                Focus::Branches => self.branches_key(vk, ctrl, shift),
                Focus::Explorer => self.explorer_key(vk, ctrl, shift),
                Focus::Search => self.search_key(vk),
                Focus::Graph => self.graph_key(vk),
                Focus::Main => self.main_key(vk, ctrl),
                Focus::Terminal => {}
            },
        }
        self.invalidate();
    }

    fn changes_key(&mut self, vk: u16, ctrl: bool, shift: bool) {
        let n = self.crows.len();
        if n == 0 {
            return;
        }
        let cur = self.focus_row.unwrap_or(0);
        let page = self.page_rows(Area::Changes);
        let next = match vk {
            0x26 => Some(cur.saturating_sub(1)),
            0x28 => Some((cur + 1).min(n - 1)),
            0x24 => Some(0),
            0x23 => Some(n - 1),
            0x21 => Some(cur.saturating_sub(page)),
            0x22 => Some((cur + page).min(n - 1)),
            _ => None,
        };
        if let Some(i) = next {
            self.focus_row = Some(i);
            if matches!(self.crows[i], CRow::File(_)) {
                self.select_file_row(i, false, shift);
                if !shift {
                    self.open_row(i);
                }
            }
            self.reveal_row(Area::Changes, i);
            return;
        }
        match (vk, ctrl) {
            (0x0D, false) | (0x20, false) => match self.crows.get(cur).copied() {
                Some(CRow::Group(g)) => {
                    let id = group_id(g) as usize;
                    self.collapsed[id] = !self.collapsed[id];
                    self.rebuild_changes();
                }
                Some(CRow::Dir(_)) => self.toggle_dir(cur, None),
                Some(CRow::File(_)) => self.open_row(cur),
                None => {}
            },
            // Left: collapse an open folder, otherwise jump to the parent folder / group
            (0x25, false) => {
                let open_dir = matches!(self.crows.get(cur), Some(CRow::Dir(d)) if self.cdirs.get(*d).map(|dr| !self.collapsed_dirs.contains(&(group_id(dr.group), dr.path.clone()))).unwrap_or(false));
                if open_dir {
                    self.toggle_dir(cur, Some(false));
                } else if let Some(CRow::Group(g)) = self.crows.get(cur).copied() {
                    // an open group collapses
                    let id = group_id(g) as usize;
                    if !self.collapsed[id] {
                        self.collapsed[id] = true;
                        self.rebuild_changes();
                        self.clamp_scroll(Area::Changes);
                    }
                } else {
                    let depth = self.crow_depth.get(cur).copied().unwrap_or(0);
                    let parent = (0..cur).rev().find(|&r| match self.crows[r] {
                        CRow::Group(_) => true,
                        CRow::Dir(_) => self.crow_depth[r] < depth,
                        CRow::File(_) => false,
                    });
                    if let Some(p) = parent {
                        self.focus_row = Some(p);
                        self.reveal_row(Area::Changes, p);
                    }
                }
            }
            // Right: expand a collapsed folder or group
            (0x27, false) => match self.crows.get(cur).copied() {
                Some(CRow::Group(g)) => {
                    let id = group_id(g) as usize;
                    if self.collapsed[id] {
                        self.collapsed[id] = false;
                        self.rebuild_changes();
                    }
                }
                _ => self.toggle_dir(cur, Some(true)),
            },
            (0x41, true) => {
                // Ctrl+A select all files
                if let Some(s) = self.status() {
                    let keys: Vec<(u8, String)> = s.files.iter().map(|f| (group_id(f.group), f.path.clone())).collect();
                    self.sel.extend(keys);
                }
            }
            (0x2E, false) => {
                let files = self.selected_files(self.focus_row);
                self.discard(files);
            }
            // Escape: back from a multi-selection to the focused row, like the Explorer
            (0x1B, false) if self.sel.len() > 1 => {
                self.sel.clear();
                if matches!(self.crows.get(cur), Some(CRow::File(_))) {
                    self.select_file_row(cur, false, false);
                }
            }
            _ => {}
        }
    }

    fn explorer_key(&mut self, vk: u16, ctrl: bool, shift: bool) {
        let n = self.ex.rows.len();
        if n == 0 || !self.explorer_active() {
            return;
        }
        let cur = self.ex.sel_index();
        let c = cur.unwrap_or(0);
        let page = self.page_rows(Area::Explorer);
        let next = match vk {
            0x26 => Some(c.saturating_sub(1)),
            0x28 => Some(if cur.is_none() { 0 } else { (c + 1).min(n - 1) }),
            0x24 => Some(0),
            0x23 => Some(n - 1),
            0x21 => Some(c.saturating_sub(page)),
            0x22 => Some((c + page).min(n - 1)),
            _ => None,
        };
        if let Some(i) = next {
            // Shift extends the selection from the anchor; Ctrl moves the focus only
            if ctrl && !shift {
                self.ex.focus_only(i);
            } else {
                self.explorer_select_ex(i, false, shift);
            }
            self.reveal_row(Area::Explorer, i);
            return;
        }
        match vk {
            0x41 if ctrl => self.explorer_select_all(),
            // Ctrl+Space toggles the focused row in the selection
            0x20 if ctrl => self.explorer_select_ex(c, true, false),
            0x1B if !self.ex.multi.is_empty() => self.explorer_select(c),
            // Enter opens the selected files in kept tabs (a folder of a multi-selection is skipped)
            0x0D if self.ex.in_multi(c) => self.explorer_open_selected(),
            // Enter opens a file in a kept tab, Space in the preview tab
            0x0D => self.explorer_activate(c, true),
            0x20 => self.explorer_activate(c, false),
            // Left: collapse an open folder, otherwise jump to the parent folder
            0x25 => {
                let row = self.ex.rows[c].clone();
                if row.dir && self.ex.open.contains(&row.path) {
                    self.toggle_explorer_dir(c, Some(false));
                } else if let Some(parent) = row.parent() {
                    if let Some(p) = self.ex.rows.iter().position(|r| r.path == parent) {
                        self.explorer_select(p);
                        self.reveal_row(Area::Explorer, p);
                    }
                }
            }
            0x27 => self.toggle_explorer_dir(c, Some(true)),
            0x71 if cur.is_some() => self.explorer_rename(c),
            // Del: to the Recycle Bin; Shift+Del: for good, like VS Code
            0x2E if cur.is_some() && shift => self.explorer_delete_permanently(c),
            0x2E if cur.is_some() => self.explorer_delete(c),
            // Ctrl+C / Ctrl+X / Ctrl+V: copy, cut and paste files and folders, like VS Code
            0x43 if ctrl && cur.is_some() => self.explorer_clip(c, false),
            0x58 if ctrl && cur.is_some() => self.explorer_clip(c, true),
            0x56 if ctrl => self.explorer_paste(self.explorer_target()),
            _ => {}
        }
        if let Some(i) = self.ex.sel_index() {
            self.reveal_row(Area::Explorer, i);
        }
    }

    fn branches_key(&mut self, vk: u16, ctrl: bool, shift: bool) {
        let n = self.brows.len();
        if n == 0 || !self.st.branches_open {
            return;
        }
        let cur = self.branch_sel_index().unwrap_or(0);
        let page = self.page_rows(Area::Branches);
        let next = match vk {
            0x26 => Some(cur.saturating_sub(1)),
            0x28 => Some(if self.branch_sel_index().is_none() { 0 } else { (cur + 1).min(n - 1) }),
            0x24 => Some(0),
            0x23 => Some(n - 1),
            0x21 => Some(cur.saturating_sub(page)),
            0x22 => Some((cur + page).min(n - 1)),
            _ => None,
        };
        if let Some(i) = next {
            // Shift extends the selection from the anchor; Ctrl moves the focus only
            if ctrl && !shift {
                self.branch_sel = self.brow_key(i);
            } else {
                self.select_branch_row_ex(i, false, shift);
            }
            self.reveal_row(Area::Branches, i);
            return;
        }
        match vk {
            0x41 if ctrl => self.select_all_branch_rows(),
            // Ctrl+Space toggles the focused ref in the selection
            0x20 if ctrl => self.select_branch_row_ex(cur, true, false),
            0x2E => self.delete_selected_refs(),
            0x1B if !self.branch_multi.is_empty() => {
                self.branch_multi.clear();
                if matches!(self.brows.get(cur), Some(BRow::Ref(_))) {
                    self.select_branch_row(cur);
                }
            }
            0x0D | 0x20 => self.branch_activate(cur),
            // Left: collapse the group, or jump to it from one of its refs
            0x25 => match self.brows.get(cur) {
                Some(BRow::Group { .. }) => self.toggle_branch_group(cur, Some(false)),
                Some(BRow::Ref(_)) => {
                    if let Some(p) = (0..cur).rev().find(|&r| matches!(self.brows[r], BRow::Group { .. })) {
                        self.select_branch_row(p);
                        self.reveal_row(Area::Branches, p);
                    }
                }
                None => {}
            },
            0x27 => self.toggle_branch_group(cur, Some(true)),
            // F2: rename a local branch
            0x71 => {
                if let Some(rf) = self.branch_ref(cur).filter(|r| r.kind == RefKind::Head) {
                    self.rename_branch_named(rf.name);
                }
            }
            _ => {}
        }
        self.reveal_row(Area::Branches, self.branch_sel_index().unwrap_or(0));
    }

    fn graph_key(&mut self, vk: u16) {
        // Escape leaves the search results, like clearing VS Code's filter box
        if vk == 0x1B && self.hist.search.is_some() {
            self.set_graph_search(None);
            return;
        }
        let n = self.commits.len();
        if n == 0 {
            return;
        }
        let cur = self.graph_sel.unwrap_or(0);
        let page = self.page_rows(Area::Graph);
        let next = match vk {
            0x26 => cur.saturating_sub(1),
            0x28 => if self.graph_sel.is_none() { 0 } else { (cur + 1).min(n - 1) },
            0x24 => 0,
            0x23 => n - 1,
            0x21 => cur.saturating_sub(page),
            0x22 => (cur + page).min(n - 1),
            // Enter opens the commit in a kept tab, Space in the preview tab (like a click)
            0x0D | 0x20 => {
                if let Some(c) = self.commits.get(cur).cloned() {
                    self.graph_sel = Some(cur);
                    self.open_graph_item(c, vk == 0x0D);
                }
                return;
            }
            _ => return,
        };
        self.graph_sel = Some(next);
        self.reveal_row(Area::Graph, next);
        if next + 5 >= n && self.has_more && !self.log_loading {
            self.load_log(true);
        }
    }

    fn main_key(&mut self, vk: u16, ctrl: bool) {
        if let MainView::Commit(cv) = &mut self.view {
            let n = cv.files.len();
            if n > 0 && matches!(vk, 0x26 | 0x28 | 0x0D) {
                let cur = cv.sel.unwrap_or(0);
                let sel = match vk {
                    0x26 => cur.saturating_sub(1),
                    0x28 => if cv.sel.is_none() { 0 } else { (cur + 1).min(n - 1) },
                    _ => {
                        self.open_commit_file(cur);
                        return;
                    }
                };
                cv.sel = Some(sel);
                // keep the selected file in view (rows sit below the commit header)
                let (rh22, view) = (self.s(22), rh(&self.l.main_body));
                let MainView::Commit(cv) = &self.view else { return };
                let top = self.s(12) + self.commit_header_h(cv) + sel as i32 * rh22;
                let s = &mut self.scroll[Area::Main as usize];
                if top < *s {
                    *s = top;
                } else if top + rh22 > *s + view {
                    *s = top + rh22 - view;
                }
                self.clamp_scroll(Area::Main);
                self.invalidate();
                return;
            }
        }
        let lh = self.line_h();
        let page = rh(&self.l.main_body) - lh;
        match (vk, ctrl) {
            (0x26, _) => self.scroll_by(Area::Main, -lh),
            (0x28, _) => self.scroll_by(Area::Main, lh),
            (0x21, _) => self.scroll_by(Area::Main, -page),
            (0x22, _) => self.scroll_by(Area::Main, page),
            (0x24, _) => self.scroll_by(Area::Main, -i32::MAX / 2),
            (0x23, _) => self.scroll_by(Area::Main, i32::MAX / 2),
            (0x25, _) => {
                self.hscroll = (self.hscroll - self.fonts.mono_w * 8).max(0);
            }
            (0x27, _) => self.hscroll = (self.hscroll + self.fonts.mono_w * 8).min(self.diff_hscroll_max()),
            // a read-only file view (a file with merge conflicts) copies and selects like a diff
            (0x43, true) | (0x2D, true) if matches!(self.view, MainView::File(_)) => self.copy_readonly_selection(),
            (0x41, true) if matches!(self.view, MainView::File(_)) => self.select_all_readonly(),
            (0x43, true) | (0x2D, true) => self.copy_diff_selection(),
            // all the text of one side: the one selected in, else the modified one
            (0x41, true) => {
                let inline = self.st.inline_diff;
                if let MainView::Diff(d) = &mut self.view {
                    if !d.rows.is_empty() {
                        let side = if inline { 0 } else { d.tsel.map(|t| t.side).unwrap_or(1) };
                        let last = d.rows.len() - 1;
                        d.tsel = Some(crate::app::TextSel { side, anchor: (0, 0), cur: (last, usize::MAX) });
                        d.sel = Some((0, last));
                    }
                }
            }
            (0x08, _) => self.go_back(),
            (0x1B, _) => match &mut self.view {
                MainView::Diff(d) => {
                    d.sel = None;
                    d.tsel = None;
                }
                MainView::File(f) if !f.ed.editable => {
                    let cur = f.ed.cur;
                    f.move_to(cur, false);
                }
                _ => {}
            },
            (0x53, false) => self.apply_lines(None, 0),
            (0x55, false) => self.apply_lines(None, 1),
            _ => {}
        }
    }
}

/// Draws a small "source control" branch glyph (two commits + branch).
pub fn draw_branch_icon(g: &Gfx, cx: i32, cy: i32, size: i32, color: u32, scale: f32) {
    let s = size as f32;
    let pw = ((s / 12.0).round() as i32).max((scale * 1.5).round() as i32).max(1);
    let r = (s * 0.13).round() as i32;
    let (x1, y1) = (cx - (s * 0.22) as i32, cy - (s * 0.30) as i32);
    let (x2, y2) = (cx - (s * 0.22) as i32, cy + (s * 0.30) as i32);
    let (x3, y3) = (cx + (s * 0.22) as i32, cy - (s * 0.16) as i32);
    g.line(x1, y1 + r, x2, y2 - r, color, pw);
    let pts = [POINT { x: x3, y: y3 + r }, POINT { x: x3, y: cy + (s * 0.05) as i32 }, POINT { x: x1, y: cy }, POINT { x: x1, y: cy + (s * 0.15) as i32 }];
    g.bezier(&pts, color, pw);
    for (x, y) in [(x1, y1), (x2, y2), (x3, y3)] {
        g.ring(x, y, r, color, pw);
    }
}

/// Stroke width of the outline icons drawn at `size`, like `draw_branch_icon`'s.
fn icon_pen(size: i32, scale: f32) -> i32 {
    ((size as f32 / 12.0).round() as i32).max((scale * 1.5).round() as i32).max(1)
}

/// Claude Code's activity bar icon: a starburst of spokes of alternating length.
pub fn draw_claude_icon(g: &Gfx, cx: i32, cy: i32, size: i32, color: u32, scale: f32) {
    let s = size as f32;
    let pw = icon_pen(size, scale);
    let n = 12;
    for k in 0..n {
        let a = k as f32 * std::f32::consts::TAU / n as f32 - std::f32::consts::FRAC_PI_2;
        let (r0, r1) = (s * 0.08, if k % 2 == 0 { s * 0.44 } else { s * 0.32 });
        let (c, si) = (a.cos(), a.sin());
        g.line(cx + (c * r0).round() as i32, cy + (si * r0).round() as i32, cx + (c * r1).round() as i32, cy + (si * r1).round() as i32, color, pw);
    }
}

/// Codex's activity bar icon: a terminal prompt (`>_`) in a rounded frame.
pub fn draw_codex_icon(g: &Gfx, cx: i32, cy: i32, size: i32, color: u32, scale: f32) {
    let s = size as f32;
    let pw = icon_pen(size, scale);
    let (hw, hh) = ((s * 0.42) as i32, (s * 0.34) as i32);
    let rr = (s * 0.12) as i32;
    let (l, t, r, b) = (cx - hw, cy - hh, cx + hw, cy + hh);
    // frame: four sides and quarter-circle corners
    g.line(l + rr, t, r - rr, t, color, pw);
    g.line(l + rr, b, r - rr, b, color, pw);
    g.line(l, t + rr, l, b - rr, color, pw);
    g.line(r, t + rr, r, b - rr, color, pw);
    let k = (rr as f32 * 0.5523) as i32;
    for (x0, y0, x1, y1, x2, y2, x3, y3) in [
        (l, t + rr, l, t + rr - k, l + rr - k, t, l + rr, t),
        (r - rr, t, r - rr + k, t, r, t + rr - k, r, t + rr),
        (r, b - rr, r, b - rr + k, r - rr + k, b, r - rr, b),
        (l + rr, b, l + rr - k, b, l, b - rr + k, l, b - rr),
    ] {
        g.bezier(&[POINT { x: x0, y: y0 }, POINT { x: x1, y: y1 }, POINT { x: x2, y: y2 }, POINT { x: x3, y: y3 }], color, pw);
    }
    // prompt: a chevron and an underscore
    let (px, py, ph) = (cx - (s * 0.22) as i32, cy, (s * 0.13) as i32);
    g.line(px, py - ph, px + ph, py, color, pw);
    g.line(px + ph, py, px, py + ph, color, pw);
    g.line(cx + (s * 0.02) as i32, py + ph, cx + (s * 0.22) as i32, py + ph, color, pw);
}

/// Cursor Agent's activity bar icon: an isometric cube (a hexagon with three inner edges).
pub fn draw_cursor_icon(g: &Gfx, cx: i32, cy: i32, size: i32, color: u32, scale: f32) {
    let s = size as f32;
    let pw = icon_pen(size, scale);
    let r = s * 0.44;
    let v: Vec<(i32, i32)> = (0..6)
        .map(|k| {
            let a = k as f32 * std::f32::consts::TAU / 6.0 - std::f32::consts::FRAC_PI_2;
            (cx + (a.cos() * r).round() as i32, cy + (a.sin() * r).round() as i32)
        })
        .collect();
    for k in 0..6 {
        let (a, b) = (v[k], v[(k + 1) % 6]);
        g.line(a.0, a.1, b.0, b.1, color, pw);
    }
    // inner edges from the center to the top, lower right and lower left corners
    for k in [0, 2, 4] {
        g.line(cx, cy, v[k].0, v[k].1, color, pw);
    }
}

pub fn hwnd_null() -> HWND {
    null_mut()
}
