//! Editor tabs for the main area (diffs, files, commits), with VS Code's preview tab:
//! a single click opens a preview tab (italic title) that the next open replaces; a double
//! click, double-clicking the tab or "Keep Open" keeps it. Pinned tabs stay at the left
//! of the strip, show a pin instead of the close button and survive "Close Others" /
//! "Close All", `Ctrl+W` and a middle click. Tabs are reordered by dragging them.
//! Closed tabs can be reopened (Ctrl+Shift+T), and Ctrl+Tab switches between the tabs in
//! most recently used order, both like VS Code.

use std::path::PathBuf;

use crate::app::*;
use crate::editor::Pos;
use crate::git::Commit;
use crate::quickopen::PickMode;
use crate::ui::Menu;
use crate::win::{self, MenuItem};

/// Closed tabs "Reopen Closed Editor" remembers.
const CLOSED_MAX: usize = 20;

/// A closed tab "Reopen Closed Editor" (Ctrl+Shift+T) can bring back: a file, a change's
/// diff or a commit (a terminal can't be reopened: its process is gone).
pub struct ClosedTab {
    key: String,
    /// The folder it belonged to (another folder's tabs are not reopened).
    root: Option<PathBuf>,
    /// The active repository then: a change, commit or stash tab belongs to it, and isn't
    /// reopened after Switch Repository (see `repos.rs`).
    repo: Option<PathBuf>,
    /// Where it was in the strip.
    index: usize,
    pinned: bool,
    scroll: i32,
    hscroll: i32,
    /// The caret of a file tab.
    cur: Option<Pos>,
    /// A commit tab's commit (and stash index).
    commit: Option<(Commit, Option<usize>)>,
}

#[derive(Default)]
pub struct Reopen {
    /// Most recently closed last.
    stack: Vec<ClosedTab>,
    /// A reopened tab still loading: (view gen, scroll, hscroll, caret) put back when it loads.
    pending: Option<(u64, i32, i32, Option<Pos>)>,
}

/// The file of a tab key ("file:<path>", "change:<group>:<path>").
pub fn key_path(key: &str) -> Option<&str> {
    key.strip_prefix("file:").or_else(|| key.strip_prefix("change:").and_then(|k| k.split_once(':')).map(|(_, p)| p))
}

pub struct EditorTab {
    /// The tab's view. For the active tab the real view lives in `App::view` and this is
    /// `MainView::Empty`.
    pub view: MainView,
    /// Identity used to reuse a tab that already shows the same thing.
    pub key: String,
    pub preview: bool,
    /// Pinned tabs come first in `App::tabs`.
    pub pinned: bool,
    pub scroll: i32,
    pub hscroll: i32,
    /// `view_gen` of the load that fills this tab (results for other tabs are routed by it).
    pub gen: u64,
    /// When the tab was last made active (`next_use`): closing the active tab activates the
    /// most recently used one.
    pub used: u64,
}

/// A number that grows each time a tab is made active.
pub fn next_use() -> u64 {
    static USE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    USE.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// (title, description) shown for a view.
pub fn view_title(v: &MainView) -> (String, String) {
    match v {
        MainView::Diff(d) => (d.title.clone(), d.desc.clone()),
        MainView::File(f) => (f.title.clone(), f.path.clone()),
        MainView::Commit(c) if c.compare.is_some() => (c.commit.subject().to_string(), "Compare".into()),
        MainView::Commit(c) => (format!("{} ({})", c.commit.subject(), &c.commit.hash[..8.min(c.commit.hash.len())]), if c.stash.is_some() { "Stash".into() } else { "Commit".into() }),
        MainView::Message(t, _) => (t.clone(), String::new()),
        MainView::Loading(t) => (t.clone(), "Loading...".into()),
        MainView::Terminal(_) => ("Terminal".into(), "Terminal".into()),
        MainView::Empty => (String::new(), String::new()),
    }
}

impl App {
    pub fn tab_view(&self, i: usize) -> &MainView {
        if i == self.tab_active {
            &self.view
        } else {
            &self.tabs[i].view
        }
    }

    /// (title, description) of tab `i`; terminal tabs show the terminal's live title.
    pub fn tab_title(&self, i: usize) -> (String, String) {
        match self.tab_view(i) {
            MainView::Terminal(id) => match self.term_index(*id) {
                Some(k) => (self.term_display_name(k), "Terminal".into()),
                None => ("Terminal".into(), "Terminal".into()),
            },
            v => view_title(v),
        }
    }

    /// Picks the tab the next view goes into: a tab that already has `key` (activated and
    /// refreshed; returns true, so the caller doesn't load it again), else the preview tab
    /// (replaced), else a new tab after the active one. The caller then fills `self.view`.
    pub fn open_tab(&mut self, key: String, pin: bool) -> bool {
        // a tab is in one group: one open in another group is activated there (like VS Code's
        // workbench.editor.revealIfOpen)
        let found = self.find_tab(&key);
        // (while another group is in `App` the active group can't change: a tab open elsewhere
        // is left where it is rather than opened twice)
        if found.is_some_and(|(k, _)| self.in_other_group() && k != self.grp.cur) {
            return true;
        }
        if let Some((k, i)) = found {
            self.set_active_group(k);
            self.activate_tab(i);
            if pin {
                self.tabs[i].preview = false;
            }
            self.note_history();
            return true;
        }
        // like VS Code there is one preview tab: a preview open replaces it wherever it is (a
        // kept-open file only replaces it when it is the active tab)
        let reuse = if pin { Some(self.tab_active).filter(|&i| self.tabs.get(i).is_some_and(|t| t.preview)) } else { self.tabs.iter().position(|t| t.preview) };
        if let Some(i) = reuse {
            self.activate_tab_raw(i);
            let t = &mut self.tabs[i];
            t.key = key;
            t.preview = !pin;
        } else {
            // park the current view in its tab (a view without a tab, like the empty page, is dropped)
            let cur = std::mem::replace(&mut self.view, MainView::Empty);
            if let Some(t) = self.tabs.get_mut(self.tab_active) {
                t.view = cur;
                t.scroll = self.scroll[Area::Main as usize];
                t.hscroll = self.hscroll;
            }
            // new tabs go after the active one, but never among the pinned tabs
            let at = if self.tabs.is_empty() { 0 } else { (self.tab_active + 1).max(self.pinned_count()) };
            self.tabs.insert(at, EditorTab { view: MainView::Empty, key, preview: !pin, pinned: false, scroll: 0, hscroll: 0, gen: 0, used: next_use() });
            self.tab_active = at;
        }
        self.scroll[Area::Main as usize] = 0;
        self.hscroll = 0;
        self.note_history();
        self.explorer_auto_reveal();
        false
    }

    /// Like `open_tab` with `pin`, but a preview tab stays open next to the new tab instead
    /// of being replaced (for terminals, which aren't "the next file").
    pub fn open_tab_beside(&mut self, key: String) -> bool {
        // the preview tab is found again by its key afterwards: opening `key` can activate
        // another group, where the index means another tab
        let old = self.tab_active;
        let preview = self.tabs.get(old).filter(|t| t.preview).map(|t| t.key.clone());
        if preview.is_some() {
            self.tabs[old].preview = false;
        }
        let found = self.open_tab(key, true);
        if let Some((k, i)) = preview.and_then(|p| self.find_tab(&p)) {
            if let Some(t) = self.group_tab_mut(k, i) {
                t.preview = true;
            }
        }
        found
    }

    /// Records that the load with `gen` fills the active tab.
    pub fn mark_tab_gen(&mut self, gen: u64) {
        if let Some(t) = self.tabs.get_mut(self.tab_active) {
            t.gen = gen;
        }
    }

    /// Switches tabs without refreshing the newly active view.
    fn activate_tab_raw(&mut self, i: usize) {
        if i >= self.tabs.len() || i == self.tab_active {
            return;
        }
        let cur = std::mem::replace(&mut self.view, MainView::Empty);
        if let Some(t) = self.tabs.get_mut(self.tab_active) {
            t.view = cur;
            t.scroll = self.scroll[Area::Main as usize];
            t.hscroll = self.hscroll;
        }
        self.tab_active = i;
        let t = &mut self.tabs[i];
        t.used = next_use();
        self.view = std::mem::replace(&mut t.view, MainView::Empty);
        self.scroll[Area::Main as usize] = t.scroll;
        self.hscroll = t.hscroll;
        self.note_history();
    }

    pub fn activate_tab(&mut self, i: usize) {
        if i >= self.tabs.len() || i == self.tab_active {
            return;
        }
        self.activate_tab_raw(i);
        self.refresh_tab_view();
        self.explorer_auto_reveal();
        self.clamp_scroll(Area::Main);
        self.sync_term_focus();
        self.invalidate();
    }

    /// Brings the active view up to date after it was in the background: working tree diffs
    /// are reloaded (keeping the scroll position), other diffs follow the inline setting.
    pub(crate) fn refresh_tab_view(&mut self) {
        let change = match &self.view {
            MainView::Diff(d) if d.kind != DiffKind::Commit && d.back.is_none() => d.change.clone(),
            MainView::File(f) => f.change.clone(),
            _ => None,
        };
        if let Some(c) = change {
            let still = self.status().and_then(|s| s.files.iter().find(|f| f.path == c.path && f.group == c.group).cloned());
            if let Some(f) = still {
                self.load_change_view(f, true);
                return;
            }
        }
        // a diff shown in the background keeps the layout it was built with
        self.sync_diff_layout();
        self.reload_text_view_if_changed();
    }

    /// Tab `i` of group `g` is a terminal whose shell or coding agent still runs.
    fn tab_term_running(&self, g: usize, i: usize) -> bool {
        match self.group_view(g, i) {
            MainView::Terminal(id) => self.term_index(*id).is_some_and(|k| self.terms[k].exited.is_none()),
            _ => false,
        }
    }

    /// Like VS Code (`terminal.integrated.confirmOnKill: editor`), closing terminal tabs whose
    /// process still runs asks first: Ctrl+W is also "delete word" in many prompts, and closing
    /// kills a coding agent's session. False when it asked (`then` runs on Terminate).
    fn confirm_kill(&mut self, keys: &[String], then: impl FnOnce(&mut App) + 'static) -> bool {
        let n = keys.iter().filter(|k| self.find_tab(k).is_some_and(|(g, i)| self.tab_term_running(g, i))).count();
        if n == 0 {
            return true;
        }
        let msg = if n == 1 { "Do you want to terminate the terminal session?".to_string() } else { format!("Do you want to terminate {n} terminal sessions?") };
        self.confirm(&msg, "Its running process is killed.", &["Terminate"], move |a, _| then(a));
        false
    }

    /// Closes tab `i`, asking first when its file has unsaved changes or its terminal runs.
    pub fn close_tab(&mut self, i: usize) {
        if let Some(key) = self.tabs.get(i).map(|t| t.key.clone()) {
            let k = key.clone();
            if !self.confirm_kill(&[key], move |a| a.close_key_now(&k)) {
                return;
            }
        }
        if self.tab_dirty(i) {
            let key = self.tabs[i].key.clone();
            self.confirm_unsaved(vec![key.clone()], move |a| a.close_key_now(&key));
            return;
        }
        self.close_tab_now(i);
    }

    /// Closes tab `i` (unsaved changes are dropped); closing a terminal tab kills its
    /// terminal (unless it was just moved to the panel).
    pub fn close_tab_now(&mut self, i: usize) {
        if i >= self.tabs.len() {
            return;
        }
        let term = match self.tab_view(i) {
            MainView::Terminal(id) => Some(*id),
            _ => None,
        };
        self.remember_closed(i);
        if i == self.tab_active {
            self.tabs.remove(i);
            self.activate_recent_tab();
        } else {
            self.tabs.remove(i);
            if i < self.tab_active {
                self.tab_active -= 1;
            }
        }
        if let Some(k) = term.and_then(|id| self.term_index(id)).filter(|&k| self.terms[k].editor) {
            self.remove_term(k);
        }
        self.sync_term_focus();
        self.clamp_scroll(Area::Main);
        // closing the last tab of a group closes the group
        self.note_group_emptied();
        self.prune_empty_groups();
        self.invalidate();
    }

    /// The active tab was taken out of the strip: the most recently used tab takes over (like
    /// VS Code's workbench.editor.focusRecentEditorAfterClose), or the group shows nothing.
    pub(crate) fn activate_recent_tab(&mut self) {
        if self.tabs.is_empty() {
            self.tab_active = 0;
            self.view = MainView::Empty;
            self.scroll[Area::Main as usize] = 0;
            self.hscroll = 0;
            return;
        }
        let n = (0..self.tabs.len()).max_by_key(|&k| self.tabs[k].used).unwrap_or(0);
        let t = &mut self.tabs[n];
        t.used = next_use();
        self.view = std::mem::replace(&mut t.view, MainView::Empty);
        self.scroll[Area::Main as usize] = t.scroll;
        self.hscroll = t.hscroll;
        self.tab_active = n;
        self.refresh_tab_view();
        self.explorer_auto_reveal();
    }

    /// Closes the tab with `key`, in whichever group it is (unsaved changes are dropped).
    pub fn close_key_now(&mut self, key: &str) {
        if let Some((g, i)) = self.find_tab(key) {
            self.with_group(g, |a| a.close_tab_now(i));
            self.prune_empty_groups();
        }
    }

    /// `Ctrl+W` / `Ctrl+F4`: closes the active tab unless it is pinned (like VS Code, a pinned
    /// tab is only closed from its menu, or after unpinning it).
    pub fn close_active_tab(&mut self) {
        // like VS Code, closing in a group without tabs closes the group
        if self.tabs.is_empty() && self.group_count() > 1 {
            self.close_group();
            return;
        }
        if self.tabs.get(self.tab_active).map(|t| !t.pinned).unwrap_or(false) {
            self.close_tab(self.tab_active);
        }
    }

    /// Closes the tabs with the given keys (asking first when some have unsaved changes).
    pub(crate) fn close_keys(&mut self, keys: Vec<String>) {
        let k = keys.clone();
        if !self.confirm_kill(&keys, move |a| a.close_keys_unsaved(k)) {
            return;
        }
        self.close_keys_unsaved(keys);
    }

    fn close_keys_unsaved(&mut self, keys: Vec<String>) {
        let dirty: Vec<String> = keys.iter().filter(|k| self.find_tab(k).is_some_and(|(g, i)| self.group_tab_dirty(g, i))).cloned().collect();
        if !dirty.is_empty() {
            self.confirm_unsaved(dirty, move |a| a.close_keys_now(&keys));
            return;
        }
        self.close_keys_now(&keys);
    }

    fn close_keys_now(&mut self, keys: &[String]) {
        // the active tab goes last, so the views of the tabs in between aren't reloaded
        let active = self.tabs.get(self.tab_active).map(|t| t.key.clone());
        let mut keys = keys.to_vec();
        keys.sort_by_key(|k| Some(k) == active.as_ref());
        for k in &keys {
            self.close_key_now(k);
        }
        self.invalidate();
    }

    /// Keys of the unpinned tabs among `range`, other than `except`.
    fn unpinned_keys(&self, range: impl Iterator<Item = usize>, except: usize) -> Vec<String> {
        range.filter(|&i| i != except && !self.tabs[i].pinned).map(|i| self.tabs[i].key.clone()).collect()
    }

    /// "Close Others": closes every unpinned tab but `keep`.
    pub fn close_other_tabs(&mut self, keep: usize) {
        if keep >= self.tabs.len() {
            return;
        }
        self.activate_tab(keep);
        let keys = self.unpinned_keys(0..self.tabs.len(), keep);
        self.close_keys(keys);
    }

    /// "Close to the Right": closes the unpinned tabs right of `of`.
    pub fn close_tabs_right(&mut self, of: usize) {
        if of >= self.tabs.len() {
            return;
        }
        if self.tab_active > of && !self.tabs[self.tab_active].pinned {
            self.activate_tab(of);
        }
        let keys = self.unpinned_keys(of + 1..self.tabs.len(), usize::MAX);
        self.close_keys(keys);
    }

    /// "Close All" of a tab's menu: closes every unpinned tab of its group.
    pub fn close_all_tabs(&mut self) {
        let keys = self.unpinned_keys(0..self.tabs.len(), usize::MAX);
        self.close_keys(keys);
    }

    /// "View: Close All Editors" (Ctrl+Shift+W): closes every unpinned tab of every group.
    pub fn close_all_editors(&mut self) {
        let keys: Vec<String> = self.all_tabs().into_iter().map(|(g, i)| &self.group_tabs(g)[i]).filter(|t| !t.pinned).map(|t| t.key.clone()).collect();
        self.close_keys(keys);
    }

    /// Keeps a preview tab open (the next file no longer replaces it).
    pub fn keep_tab(&mut self, i: usize) {
        if let Some(t) = self.tabs.get_mut(i) {
            t.preview = false;
            self.invalidate();
        }
    }

    pub fn pinned_count(&self) -> usize {
        self.tabs.iter().take_while(|t| t.pinned).count()
    }

    /// Pins tab `i` (it moves to the end of the pinned tabs and is kept open) or unpins it
    /// (it moves to the start of the unpinned tabs).
    pub fn set_tab_pinned(&mut self, i: usize, pinned: bool) {
        let Some(t) = self.tabs.get_mut(i) else { return };
        if t.pinned == pinned {
            return;
        }
        t.pinned = pinned;
        t.preview = false;
        // either way the tab lands on the boundary between the pinned and the other tabs
        let to = self.tabs.iter().enumerate().filter(|&(k, t)| k != i && t.pinned).count();
        self.move_tab(i, to);
        self.invalidate();
    }

    /// Moves tab `from` to index `to` (the tabs between shift over), keeping the active tab
    /// active.
    pub fn move_tab(&mut self, from: usize, to: usize) {
        let n = self.tabs.len();
        if from >= n || to >= n || from == to {
            return;
        }
        let t = self.tabs.remove(from);
        self.tabs.insert(to, t);
        let a = self.tab_active;
        self.tab_active = if a == from {
            to
        } else if from < a && a <= to {
            a - 1
        } else if to <= a && a < from {
            a + 1
        } else {
            a
        };
        self.invalidate();
    }

    /// The indices tab `i` can be dragged to (inclusive): its own group, pinned or not.
    pub fn tab_drag_range(&self, i: usize) -> (usize, usize) {
        let pc = self.pinned_count();
        if self.tabs.get(i).map(|t| t.pinned).unwrap_or(false) {
            (0, pc.saturating_sub(1))
        } else {
            (pc, self.tabs.len().saturating_sub(1))
        }
    }

    /// Activates the next (`delta` 1) or previous (-1) tab, wrapping around.
    pub fn cycle_tab(&mut self, delta: i32) {
        let n = self.tabs.len() as i32;
        if n > 1 {
            self.activate_tab((self.tab_active as i32 + delta).rem_euclid(n) as usize);
        }
    }

    /// Ctrl+Tab / Ctrl+Shift+Tab, like VS Code's "View: Quick Open Previous Recently Used
    /// Editor in Group" / "View: Quick Open Least Recently Used Editor in Group": a quick pick
    /// of the tabs, most recently used first, with the previous one (or the least recently used
    /// one) selected. More Tab presses while Ctrl is held move the selection, and releasing
    /// Ctrl opens it (the way Ctrl+P, P works in Go to File), so a quick Ctrl+Tab flips between
    /// the last two tabs.
    pub fn quick_switch_editor(&mut self, back: bool) {
        let n = self.tabs.len();
        if n == 0 {
            return;
        }
        let mut order: Vec<usize> = (0..n).collect();
        order.sort_by_key(|&i| std::cmp::Reverse(self.tabs[i].used));
        let items = order
            .iter()
            .map(|&i| {
                let (title, desc) = self.tab_title(i);
                let key = self.tabs[i].key.clone();
                let (desc, icon) = match (self.tab_view(i), self.key_file(&key)) {
                    (MainView::Terminal(_), _) => (String::new(), '\u{E756}'),
                    // a file's folder, like the editor picker of VS Code
                    (_, Some(p)) => (p.rsplit_once('/').map(|(d, _)| d.to_string()).unwrap_or_default(), '\u{E8A5}'),
                    _ => (desc, '\u{E8A5}'),
                };
                pi(title, desc, icon, key)
            })
            .collect();
        self.open_pick("Select an editor to open", items, PickMode::Editors, |a, it| {
            if let Some(i) = a.tabs.iter().position(|t| t.key == it.data) {
                a.focus = Focus::Main;
                a.activate_tab(i);
                a.sync_term_focus();
            }
        });
        let at = if back { n - 1 } else { 1.min(n - 1) };
        if let Some(Overlay { kind: OverlayKind::Pick { sel, .. } }) = &mut self.overlay {
            *sel = at;
        }
        self.reveal_row(Area::Pick, at);
        // from the Command Palette (Ctrl not held) the picker stays open
        self.qo.nav = crate::key_down(windows_sys::Win32::UI::Input::KeyboardAndMouse::VK_CONTROL);
    }

    /// Ctrl+Tab / Ctrl+Shift+Tab pressed in an open picker: the editor picker moves its
    /// selection (releasing Ctrl opens it), another picker switches to the editor picker.
    pub fn editor_pick_shortcut(&mut self, back: bool) {
        if self.pick_mode == PickMode::Editors {
            self.overlay_key(if back { 0x26 } else { 0x28 });
            self.qo.nav = true;
        } else {
            self.quick_switch_editor(back);
        }
    }

    /// Remembers tab `i`, about to close, for "Reopen Closed Editor".
    fn remember_closed(&mut self, i: usize) {
        let Some(t) = self.tabs.get(i) else { return };
        let key = t.key.clone();
        let pinned = t.pinned;
        let (scroll, hscroll) = if i == self.tab_active { (self.scroll[Area::Main as usize], self.hscroll) } else { (t.scroll, t.hscroll) };
        let commit_of = |c: &CommitView| Some((c.commit.clone(), c.stash));
        let (cur, commit) = match self.tab_view(i) {
            MainView::File(f) if f.ed.editable => (Some(f.ed.cur), None),
            MainView::Commit(c) => (None, commit_of(c)),
            // a commit tab showing one of its files
            MainView::Diff(d) => match d.back.as_deref() {
                Some(MainView::Commit(c)) => (None, commit_of(c)),
                _ => (None, None),
            },
            _ => (None, None),
        };
        if !(key.starts_with("file:") || key.starts_with("change:") || commit.is_some()) {
            return;
        }
        let (root, repo) = (self.folder(), self.root());
        let stack = &mut self.reopen.stack;
        stack.retain(|c| c.key != key);
        stack.push(ClosedTab { key, root, repo, index: i, pinned, scroll, hscroll, cur, commit });
        if stack.len() > CLOSED_MAX {
            stack.remove(0);
        }
    }

    /// "View: Reopen Closed Editor" (Ctrl+Shift+T): opens the most recently closed tab again
    /// where it was, with its scroll position and caret. Tabs that are open again already, or
    /// whose file is gone, are skipped.
    pub fn reopen_closed_editor(&mut self) {
        let (root, repo) = (self.folder(), self.root());
        while let Some(c) = self.reopen.stack.pop() {
            let other_repo = !c.key.starts_with("file:") && c.repo != repo;
            if c.root != root || other_repo || self.find_tab(&c.key).is_some() {
                continue;
            }
            if self.reopen_tab(&c) {
                self.focus = Focus::Main;
                self.sync_term_focus();
                return;
            }
        }
    }

    /// Opens the file or the change of tab key `key` ("file:<path>", "change:<group>:<path>")
    /// in a tab; false when the key is another kind or its file is gone.
    pub(crate) fn open_key(&mut self, key: &str, pin: bool) -> bool {
        let Some(root) = self.folder() else { return false };
        if let Some(p) = key.strip_prefix("file:") {
            let ok = root.join(p).is_file();
            if ok {
                self.open_file_viewer(p.to_string(), pin);
            }
            ok
        } else if let Some((g, p)) = key.strip_prefix("change:").and_then(|k| k.split_once(':')) {
            let change = self.status().and_then(|s| s.files.iter().find(|f| group_id(f.group).to_string() == g && f.path == p).cloned());
            match change {
                Some(f) => {
                    self.open_change(f, pin);
                    true
                }
                // the change is gone (committed, discarded): the file itself, if it is still there
                None if root.join(self.folder_path(p)).is_file() => {
                    self.open_file_viewer(self.folder_path(p), pin);
                    true
                }
                None => false,
            }
        } else {
            false
        }
    }

    fn reopen_tab(&mut self, c: &ClosedTab) -> bool {
        if self.folder().is_none() {
            return false;
        }
        // the preview tab stays open: the reopened tab goes next to it
        let preview = self.tabs.get(self.tab_active).filter(|t| t.preview).map(|t| t.key.clone());
        if preview.is_some() {
            self.tabs[self.tab_active].preview = false;
        }
        let opened = if c.key.starts_with("file:") || c.key.starts_with("change:") {
            self.open_key(&c.key, true)
        } else if let (Some((commit, stash)), true) = (c.commit.clone(), self.root().is_some()) {
            self.open_commit(commit, stash, true);
            true
        } else {
            false
        };
        if let Some(k) = preview {
            if let Some(t) = self.tabs.iter_mut().find(|t| t.key == k) {
                t.preview = true;
            }
        }
        if !opened || self.tab_active >= self.tabs.len() {
            return opened;
        }
        // back to its place in the strip
        if c.pinned {
            self.set_tab_pinned(self.tab_active, true);
        }
        let i = self.tab_active;
        let (lo, hi) = self.tab_drag_range(i);
        self.move_tab(i, c.index.clamp(lo, hi));
        let gen = self.tabs[self.tab_active].gen;
        if matches!(self.view, MainView::Loading(_)) {
            self.reopen.pending = Some((gen, c.scroll, c.hscroll, c.cur));
        } else {
            self.restore_reopened(c.scroll, c.hscroll, c.cur);
        }
        true
    }

    /// A view finished loading into the tab with `gen`: a reopened tab gets its scroll
    /// position and caret back.
    pub fn take_reopen_pending(&mut self, gen: u64) {
        match self.reopen.pending {
            Some((g, scroll, hscroll, cur)) if g == gen => {
                self.reopen.pending = None;
                self.restore_reopened(scroll, hscroll, cur);
            }
            _ => {}
        }
    }

    fn restore_reopened(&mut self, scroll: i32, hscroll: i32, cur: Option<Pos>) {
        if let (MainView::File(f), Some(p)) = (&mut self.view, cur) {
            if f.ed.editable && !f.lines.is_empty() {
                let l = p.0.min(f.lines.len() - 1);
                let c = p.1.min(crate::editor::char_len(&f.lines[l]));
                f.move_to((l, c), false);
            }
        }
        self.scroll[Area::Main as usize] = scroll;
        self.hscroll = hscroll;
        self.clamp_scroll(Area::Main);
        self.invalidate();
    }

    /// Context menu of tab `i`.
    pub fn tab_menu(&mut self, i: usize, m: &mut Menu) -> Vec<MenuItem> {
        let n = self.tabs.len();
        let preview = self.tabs.get(i).map(|t| t.preview).unwrap_or(false);
        let pinned = self.tabs.get(i).map(|t| t.pinned).unwrap_or(false);
        let others = (0..n).any(|k| k != i && !self.tabs[k].pinned);
        let right = (i + 1..n).any(|k| !self.tabs[k].pinned);
        let any = self.tabs.iter().any(|t| !t.pinned);
        // as a path of the open folder (a diff's path is the repository's)
        let path = self.view_file(self.tab_view(i));
        let mut v = vec![
            m.it(if pinned { "Close" } else { "Close\tCtrl+W" }, move |a| a.close_tab(i)),
            m.it_if("Close Others", others, move |a| a.close_other_tabs(i)),
            m.it_if("Close to the Right", right, move |a| a.close_tabs_right(i)),
            m.it_if("Close All	Ctrl+Shift+W", any, |a| a.close_all_tabs()),
            MenuItem::Sep,
            m.it_if("Keep Open", preview, move |a| a.keep_tab(i)),
            if pinned { m.it("Unpin", move |a| a.set_tab_pinned(i, false)) } else { m.it("Pin", move |a| a.set_tab_pinned(i, true)) },
            MenuItem::Sep,
            // editor groups (groups.rs): the tab moves, it is shown in one group at a time
            m.it("Split Right\tCtrl+\\", move |a| a.split_tab(i, true)),
            m.it("Split Left", move |a| a.split_tab(i, false)),
            m.it_if("Move into Left Group\tCtrl+Alt+Left", self.grp.active > 0 || n > 1, move |a| a.move_tab_dir(i, false)),
            m.it_if("Move into Right Group\tCtrl+Alt+Right", self.grp.active + 1 < self.group_count() || n > 1, move |a| a.move_tab_dir(i, true)),
        ];
        if let MainView::Terminal(id) = *self.tab_view(i) {
            v.push(MenuItem::Sep);
            v.push(m.it("Move Terminal into Panel", move |a| {
                if let Some(k) = a.term_index(id) {
                    a.move_terminal_to_panel(k);
                }
            }));
            v.push(m.it("Rename Terminal...", move |a| {
                if let Some(k) = a.term_index(id) {
                    a.rename_terminal(k);
                }
            }));
        }
        if let (Some(p), Some(root)) = (path.filter(|p| !p.is_empty()), self.folder()) {
            // a Windows path (the relative path is '/' separated)
            let abs = root.join(&p).display().to_string().replace('/', "\\");
            // a deleted file is not in the Explorer
            let on_disk = self.tab_reveal_path(i).is_some();
            let rel = p.clone();
            v.push(MenuItem::Sep);
            v.push(m.it_if("Reveal in Explorer\tAlt+Shift+R", on_disk, move |a| a.reveal_in_explorer(&rel)));
            v.push(m.it("Copy Path", move |a| win::set_clipboard(a.hwnd, &abs)));
            v.push(m.it("Copy Relative Path", move |a| win::set_clipboard(a.hwnd, &p)));
        }
        v
    }
}
