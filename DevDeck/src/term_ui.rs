//! Integrated terminal: session lifecycle, input, selection and painting. A terminal lives
//! either in the bottom panel or in an editor tab (VS Code's "Terminal in Editor Area").

use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::mpsc::Receiver;

use windows_sys::Win32::Foundation::RECT;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetFocus, SetFocus};

use crate::app::*;
use crate::term::{self, Color, Pty, Screen, Shell, TermEvent, BOLD, DIM, INVERSE, UNDERLINE};
use crate::win::{self, rect, rh, rw, Gfx};

/// Selection as (anchor, cursor) absolute (line, col) positions.
pub type TermSel = Option<((usize, usize), (usize, usize))>;

pub struct TermSession {
    /// Stable identity (indexes shift when terminals are killed); editor tabs use `term:{id}`.
    pub id: u64,
    pub pty: Option<Pty>,
    pub rx: Receiver<TermEvent>,
    pub screen: Screen,
    pub shell: Shell,
    pub exited: Option<String>,
    /// Name given with "Rename...", shown instead of the profile name.
    pub custom_name: Option<String>,
    /// Shown in an editor tab instead of the panel.
    pub editor: bool,
    /// History scroll offset in lines (0 = following the output).
    pub scroll: usize,
    /// Wheel movement not yet scrolled (in 1/120 lines): precision touchpads send small deltas.
    pub wheel_acc: i32,
    pub sel: TermSel,
    /// Working directory it was started in when not the open folder ("Open in Integrated
    /// Terminal"); a restart after the shell exits starts there again.
    pub cwd: Option<PathBuf>,
    /// Its find widget, once opened (VS Code keeps one per terminal).
    pub find: Option<Box<crate::term_find::TermFind>>,
    /// The mouse button held down that was reported to an application tracking the mouse,
    /// and the cell (col, row, from 1) of its last report, so a motion is reported once a cell.
    pub mouse_btn: Option<u8>,
    pub mouse_cell: (usize, usize),
}

impl TermSession {
    pub fn name(&self) -> &str {
        self.custom_name.as_deref().unwrap_or(&self.shell.name)
    }
}

/// Editor tab key of terminal `id`.
pub fn term_key(id: u64) -> String {
    format!("term:{id}")
}

impl App {
    pub fn terminal_visible(&self) -> bool {
        self.st.output_visible && self.st.panel_terminal
    }

    pub fn term_index(&self, id: u64) -> Option<usize> {
        self.terms.iter().position(|t| t.id == id)
    }

    /// The terminal shown in the active editor tab.
    pub fn editor_term(&self) -> Option<usize> {
        match self.view {
            MainView::Terminal(id) => self.term_index(id),
            _ => None,
        }
    }

    /// The terminal shown in the panel (`term_active`, when it is a panel terminal).
    pub fn panel_term(&self) -> Option<usize> {
        self.terms.get(self.term_active).filter(|t| !t.editor).map(|_| self.term_active)
    }

    pub fn panel_term_count(&self) -> usize {
        self.terms.iter().filter(|t| !t.editor).count()
    }

    /// True when the terminal that gets input is the one in the editor area.
    fn target_in_editor(&self) -> bool {
        self.term_editor_focus && self.editor_term().is_some()
    }

    /// The terminal keyboard input and terminal commands go to: the editor terminal when it
    /// was focused last (and is still shown), else the panel's.
    pub fn term_target(&self) -> Option<usize> {
        if self.target_in_editor() {
            self.editor_term()
        } else {
            self.panel_term()
        }
    }

    pub fn term(&self) -> Option<&TermSession> {
        self.term_target().map(|i| &self.terms[i])
    }

    pub fn term_mut(&mut self) -> Option<&mut TermSession> {
        self.term_target().map(|i| &mut self.terms[i])
    }

    /// Whether keys and characters go to a terminal.
    pub fn term_has_focus(&self) -> bool {
        if self.focus != Focus::Terminal || self.overlay.is_some() {
            return false;
        }
        if self.term_editor_focus {
            self.editor_term().is_some()
        } else {
            self.terminal_visible()
        }
    }

    pub fn term_cell(&self) -> (i32, i32) {
        (self.fonts.mono_w.max(1), self.fonts.mono_h.max(1))
    }

    /// Width of the terminal tab list, shown on the right of the panel once there are
    /// two or more panel terminals (VS Code's default "hide when there is a single terminal").
    pub fn term_tabs_w(&self) -> i32 {
        if self.panel_term_count() < 2 {
            return 0;
        }
        self.s(160).min(rw(&self.l.output_body) * 35 / 100)
    }

    pub fn term_tabs_rect(&self) -> RECT {
        let b = self.l.output_body;
        rect(b.right - self.term_tabs_w(), b.top, b.right, b.bottom)
    }

    /// Body of the editor area, or of the panel without its tab list.
    pub fn term_area_of(&self, editor: bool) -> RECT {
        if editor {
            return self.l.main_body;
        }
        let b = self.l.output_body;
        rect(b.left, b.top, b.right - self.term_tabs_w(), b.bottom)
    }

    /// Terminal grid area inside `term_area_of`.
    pub fn term_rect_of(&self, editor: bool) -> RECT {
        self.term_rect_in(self.term_area_of(editor))
    }

    /// Terminal grid area inside terminal area `b`.
    fn term_rect_in(&self, b: RECT) -> RECT {
        rect(b.left + self.s(20), b.top + self.s(2), b.right - self.s(14), b.bottom - self.s(2))
    }

    /// Grid area of the terminal that gets input.
    pub fn term_rect(&self) -> RECT {
        self.term_rect_of(self.target_in_editor())
    }

    /// Grid size for a terminal in the editor area or the panel; None while that area is hidden.
    fn grid_size_of(&self, editor: bool) -> Option<(usize, usize)> {
        self.grid_size_in(self.term_area_of(editor))
    }

    /// Grid size for a terminal shown in terminal area `area`.
    fn grid_size_in(&self, area: RECT) -> Option<(usize, usize)> {
        let r = self.term_rect_in(area);
        if rw(&r) <= 0 || rh(&r) <= 0 {
            return None;
        }
        let (cw, ch) = self.term_cell();
        Some((((rw(&r) / cw).max(20)) as usize, ((rh(&r) / ch).max(3)) as usize))
    }

    pub fn shells(&mut self) -> Vec<Shell> {
        if self.shells.is_empty() {
            self.shells = term::detect_shells();
        }
        self.shells.clone()
    }

    fn default_shell(&mut self) -> Shell {
        let shells = self.shells();
        shells.iter().find(|s| s.name == self.st.terminal_shell).or_else(|| shells.first()).cloned().unwrap_or(Shell { name: "Command Prompt".into(), cmd: "cmd.exe".into() })
    }

    /// Starts `shell` on a new pseudo console sized to the area it will be shown in, in `dir`
    /// (None: the open folder).
    fn spawn_session(&mut self, shell: Shell, editor: bool, dir: Option<PathBuf>) -> TermSession {
        // a variable an installer changed since DevDeck started (e.g. a new PATH folder) reaches
        // the new session as it would a terminal started now
        crate::env::refresh();
        let cwd = dir.clone().or_else(|| self.folder()).or_else(|| std::env::var_os("USERPROFILE").map(Into::into)).unwrap_or_else(|| ".".into());
        let (cols, rows) = self.grid_size_of(editor).unwrap_or((80, 24));
        let id = self.term_next_id;
        self.term_next_id += 1;
        match Pty::spawn(&shell.cmd, &cwd, cols as u16, rows as u16, self.hwnd, WM_TERM, self.term_pending.clone()) {
            Ok((pty, rx)) => TermSession { id, pty: Some(pty), rx, screen: Screen::new(cols, rows), shell, exited: None, custom_name: None, editor, scroll: 0, wheel_acc: 0, sel: None, cwd: dir, find: None, mouse_btn: None, mouse_cell: (0, 0) },
            Err(e) => {
                let mut screen = Screen::new(cols, rows);
                screen.feed(format!("\x1b[31m{e}\x1b[0m\r\n").as_bytes());
                let (_, rx) = std::sync::mpsc::channel();
                self.error(e.clone());
                TermSession { id, pty: None, rx, screen, shell, exited: Some(e), custom_name: None, editor, scroll: 0, wheel_acc: 0, sel: None, cwd: dir, find: None, mouse_btn: None, mouse_cell: (0, 0) }
            }
        }
    }

    /// Opens a new panel terminal (the default profile when `shell` is None) and makes it active.
    pub fn start_terminal(&mut self, shell: Option<Shell>) {
        self.start_terminal_in(shell, None);
    }

    /// `start_terminal` in `dir` (None: the open folder).
    fn start_terminal_in(&mut self, shell: Option<Shell>, dir: Option<PathBuf>) {
        let shell = shell.unwrap_or_else(|| self.default_shell());
        let s = self.spawn_session(shell, false, dir);
        self.terms.push(s);
        self.activate_terminal(self.terms.len() - 1);
        // the tab list appears with the second terminal, which narrows every grid
        self.resize_terminal();
        self.invalidate();
    }

    /// Shows the terminal panel and opens a new terminal in it.
    pub fn new_terminal(&mut self, shell: Option<Shell>) {
        self.reveal_terminal_panel(true);
        self.start_terminal(shell);
    }

    /// Explorer's "Open in Integrated Terminal": shows the panel and opens a new terminal
    /// (default profile) in `dir`.
    pub fn new_terminal_in(&mut self, dir: PathBuf) {
        self.reveal_terminal_panel(true);
        self.start_terminal_in(None, Some(dir));
    }

    /// Opens a new terminal in an editor tab ("Terminal: Create New Terminal in Editor Area").
    pub fn new_editor_terminal(&mut self, shell: Option<Shell>) {
        let shell = shell.unwrap_or_else(|| self.default_shell());
        let s = self.spawn_session(shell, true, None);
        let id = s.id;
        self.terms.push(s);
        self.show_editor_terminal(id);
    }

    /// Opens (or activates) the editor tab of terminal `id` and focuses it.
    fn show_editor_terminal(&mut self, id: u64) {
        // Ctrl+Shift+` goes back to the tab that was shown before the first terminal tab
        if !matches!(self.view, MainView::Terminal(_)) {
            self.term_editor_prev = self.tabs.get(self.tab_active).map(|t| t.key.clone());
        }
        self.term_editor_last = Some(id);
        // the editor area is hidden while the panel covers it
        if matches!(self.panel_mode(), PanelMode::FullHeight | PanelMode::FullScreen) {
            self.st.panel_mode = PanelMode::Normal as u8;
            self.st.save();
        }
        if !self.open_tab_beside(term_key(id)) {
            self.view = MainView::Terminal(id);
        }
        self.focus = Focus::Terminal;
        self.term_editor_focus = true;
        unsafe {
            SetFocus(self.hwnd);
        }
        self.layout();
        self.resize_terminal();
        self.invalidate();
    }

    /// Ctrl+Shift+`, the editor area's Ctrl+`: focuses the terminal tab that is shown, else
    /// brings back the terminal tab used last (or the first one), else opens a new terminal
    /// in the editor area. When a terminal tab already has focus it goes back to the tab that
    /// was active before, or to the side bar.
    pub fn toggle_editor_terminal(&mut self) {
        if let Some(i) = self.editor_term() {
            if self.focus != Focus::Terminal || !self.term_editor_focus {
                let id = self.terms[i].id;
                self.show_editor_terminal(id);
                return;
            }
            let back = self.term_editor_prev.clone().and_then(|k| self.find_tab(&k));
            match back {
                Some((g, ti)) if g != self.grp.active || ti != self.tab_active => {
                    self.activate_tab_in(g, ti);
                    self.focus = Focus::Main;
                    self.sync_term_focus();
                }
                _ if self.st.sidebar_visible => {
                    self.focus = self.side_focus();
                    self.invalidate();
                }
                _ => {}
            }
            return;
        }
        let in_tab = |a: &App, id: u64| a.terms.iter().any(|t| t.id == id && t.editor) && a.find_tab(&term_key(id)).is_some();
        let last = self.term_editor_last.filter(|&id| in_tab(self, id));
        let first = || self.all_tabs().into_iter().find_map(|(g, i)| self.group_tabs(g)[i].key.strip_prefix("term:").and_then(|n| n.parse().ok())).filter(|&id| in_tab(self, id));
        match last.or_else(first) {
            Some(id) => self.show_editor_terminal(id),
            None => self.new_editor_terminal(None),
        }
    }

    /// Moves terminal `i` from the panel into an editor tab.
    pub fn move_terminal_to_editor(&mut self, i: usize) {
        let Some(t) = self.terms.get_mut(i) else { return };
        let id = t.id;
        if !t.editor {
            t.editor = true;
            t.sel = None;
            self.fix_term_active(i);
            // like closing the last terminal, moving it away hides the panel
            if self.panel_term().is_none() && self.terminal_visible() {
                self.st.output_visible = false;
                self.st.save();
            }
        }
        self.show_editor_terminal(id);
    }

    /// Moves terminal `i` from its editor tab back into the panel.
    pub fn move_terminal_to_panel(&mut self, i: usize) {
        let Some(t) = self.terms.get_mut(i) else { return };
        if t.editor {
            t.editor = false;
            t.sel = None;
            let key = term_key(t.id);
            // the session is a panel terminal now, so closing the tab keeps it running
            self.close_key_now(&key);
        }
        self.term_active = i;
        self.show_terminal(true);
        self.resize_terminal();
    }

    /// Restarts the terminal at `i` with the same profile (after its shell exited).
    fn restart_terminal(&mut self, i: usize) {
        let Some(old) = self.terms.get(i) else { return };
        let (shell, name, id, editor, dir) = (old.shell.clone(), old.custom_name.clone(), old.id, old.editor, old.cwd.clone());
        let mut s = self.spawn_session(shell, editor, dir);
        s.custom_name = name;
        s.id = id;
        self.terms[i] = s; // drops (closes) the old pseudo console
        self.invalidate();
    }

    /// Shows terminal `i`: in the panel, or its editor tab for an editor terminal.
    pub fn activate_terminal(&mut self, i: usize) {
        let Some(t) = self.terms.get(i) else { return };
        if t.editor {
            let id = t.id;
            self.show_editor_terminal(id);
            return;
        }
        self.term_active = i;
        self.invalidate();
    }

    /// Points `term_active` at a panel terminal: the current one, else the closest one at or
    /// after `near`, else before it.
    fn fix_term_active(&mut self, near: usize) {
        if self.panel_term().is_some() {
            return;
        }
        let n = self.terms.len();
        let after = (near.min(n)..n).find(|&k| !self.terms[k].editor);
        let before = (0..near.min(n)).rev().find(|&k| !self.terms[k].editor);
        self.term_active = after.or(before).unwrap_or(0);
    }

    /// Activates the next (`delta` 1) or previous (`delta` -1) panel terminal, wrapping around.
    pub fn focus_next_terminal(&mut self, delta: i32) {
        let panel: Vec<usize> = (0..self.terms.len()).filter(|&k| !self.terms[k].editor).collect();
        if panel.len() > 1 {
            let pos = panel.iter().position(|&k| k == self.term_active).unwrap_or(0) as i32;
            self.term_active = panel[(pos + delta).rem_euclid(panel.len() as i32) as usize];
        }
        self.show_terminal(true);
    }

    pub fn rename_terminal(&mut self, i: usize) {
        let Some(t) = self.terms.get(i) else { return };
        let (current, id) = (t.name().to_string(), t.id);
        self.input("Enter a new name for the terminal", &current, move |app, name| {
            if let Some(k) = app.term_index(id) {
                let name = name.trim();
                app.terms[k].custom_name = if name.is_empty() { None } else { Some(name.to_string()) };
            }
            app.invalidate();
        });
    }

    /// Makes the terminal panel visible without starting a terminal.
    fn reveal_terminal_panel(&mut self, focus: bool) {
        self.st.output_visible = true;
        self.st.panel_terminal = true;
        self.st.save();
        self.layout();
        if focus {
            self.focus = Focus::Terminal;
            self.term_editor_focus = false;
            unsafe {
                SetFocus(self.hwnd);
            }
        }
    }

    pub fn show_terminal(&mut self, focus: bool) {
        self.reveal_terminal_panel(focus);
        if self.panel_term().is_none() {
            if self.panel_term_count() > 0 {
                self.fix_term_active(self.term_active);
            } else {
                self.start_terminal(None);
            }
        }
        self.resize_terminal();
        self.invalidate();
    }

    pub fn toggle_terminal(&mut self) {
        if self.terminal_visible() && self.focus == Focus::Terminal && !self.term_editor_focus {
            self.st.output_visible = false;
            self.st.save();
            self.focus = self.side_focus();
            self.layout();
        } else {
            self.show_terminal(true);
        }
    }

    /// Kills the terminal that gets input (the active editor terminal or the panel's).
    pub fn kill_terminal(&mut self) {
        if let Some(i) = self.term_target() {
            self.kill_terminal_at(i);
        }
    }

    /// Kills one terminal instance; an editor terminal's tab is closed with it.
    pub fn kill_terminal_at(&mut self, i: usize) {
        let Some(t) = self.terms.get(i) else { return };
        if t.editor {
            let key = term_key(t.id);
            if self.find_tab(&key).is_some() {
                self.close_key_now(&key); // removes the session too (an explicit kill: not asked)
                return;
            }
        }
        self.remove_term(i);
    }

    /// Drops terminal `i` (closing its pseudo console). Removing the last panel terminal
    /// also hides the panel.
    pub fn remove_term(&mut self, i: usize) {
        if i >= self.terms.len() {
            return;
        }
        let was_panel = !self.terms[i].editor;
        self.terms.remove(i);
        if i < self.term_active {
            self.term_active -= 1;
        }
        self.fix_term_active(i);
        if was_panel && self.panel_term_count() == 0 && self.terminal_visible() {
            self.st.output_visible = false;
            self.st.save();
            if self.focus == Focus::Terminal && !self.term_editor_focus {
                self.focus = self.side_focus();
            }
            self.layout();
        }
        // the panel's tab list disappears with the second to last terminal
        self.resize_terminal();
        self.invalidate();
    }

    /// Kills editor terminals whose tab is gone (after closing several tabs at once).
    pub fn prune_editor_terms(&mut self) {
        let mut k = 0;
        while k < self.terms.len() {
            let key = term_key(self.terms[k].id);
            if self.terms[k].editor && self.find_tab(&key).is_none() {
                self.remove_term(k);
            } else {
                k += 1;
            }
        }
    }

    /// Keeps the keyboard focus in step with the active editor tab: a terminal tab that
    /// becomes active while the editor area has focus takes it, and focus leaves a terminal
    /// tab that is no longer shown.
    pub fn sync_term_focus(&mut self) {
        // the keyboard follows the active editor group only
        if self.in_other_group() {
            return;
        }
        let shown = self.editor_term().is_some();
        if let MainView::Terminal(id) = self.view {
            self.term_editor_last = Some(id);
        }
        if self.focus == Focus::Terminal && self.term_editor_focus && !shown {
            self.focus = Focus::Main;
        } else if self.focus == Focus::Main && shown {
            self.focus = Focus::Terminal;
            self.term_editor_focus = true;
        }
    }

    /// "Claude Code: Open" / "Codex: Open" / "Cursor Agent: Open": focuses the agent's running
    /// session (the terminal tab used last first, then any other, in the editor area or the
    /// panel), else starts one in an editor tab in the open folder.
    pub fn open_agent(&mut self, agent: &term::Agent) {
        let running = |t: &TermSession| t.shell.name == agent.name && t.exited.is_none();
        let last = self.term_editor_last.and_then(|id| self.term_index(id)).filter(|&i| running(&self.terms[i]));
        let Some(i) = last.or_else(|| self.terms.iter().position(running)) else {
            self.new_agent_session(agent);
            return;
        };
        if !self.terms[i].editor {
            self.reveal_terminal_panel(true);
        }
        self.activate_terminal(i);
        self.resize_terminal();
        self.invalidate();
    }

    /// Ctrl+Shift+A "Claude Code: New Session", Ctrl+Shift+O "Codex: New Session", Ctrl+Shift+U
    /// "Cursor Agent: New Session": starts the agent in a new editor tab.
    pub fn new_agent_session(&mut self, agent: &term::Agent) {
        // the PATH as it is now: an update may have put the CLI in a new folder (Codex's
        // installer does), and the old copy is still where it was
        crate::env::refresh();
        match agent.find() {
            Some(shell) => self.new_editor_terminal(Some(shell)),
            None => self.agent_missing(agent),
        }
    }

    /// Tells that `agent` is not installed and how to install it: its WinGet or PowerShell
    /// command (run it in a terminal, or copy it) and its download page.
    fn agent_missing(&mut self, agent: &term::Agent) {
        let cmd = agent.install_command();
        let actions = vec![
            ToastAction { label: "Run in Terminal".into(), act: ToastAct::Run(agent.installer()) },
            ToastAction { label: "Copy Command".into(), act: ToastAct::Copy(cmd.clone()) },
            ToastAction { label: "Copy Link".into(), act: ToastAct::Copy(agent.url.into()) },
        ];
        self.push_toast(Toast {
            kind: ToastKind::Warning,
            message: format!("{} is not installed (no {} found). Install it with {}, then start a new session again:", agent.name, agent.exe_names(), agent.install_tool()),
            expires: std::time::Instant::now(),
            code: Some(cmd),
            link: Some(agent.url.into()),
            actions,
            copied: None,
        });
    }

    pub fn select_shell(&mut self) {
        let current = self.default_shell().name;
        let items = self
            .shells()
            .into_iter()
            .map(|s| {
                let mut it = pi(s.name.clone(), s.cmd.clone(), '\u{E756}', s.name.clone());
                if s.name == current {
                    it.sep = "default".into();
                }
                it
            })
            .collect();
        // like VS Code, this only changes the profile used by new terminals
        self.pick("Select your default terminal profile", items, |app, it| {
            app.st.terminal_shell = it.data.clone();
            app.st.save();
            app.show_terminal(true);
        });
    }

    /// Resizes every terminal's emulator and pseudo console to the area it is shown in.
    pub fn resize_terminal(&mut self) {
        let panel = if self.terminal_visible() { self.grid_size_of(false) } else { None };
        let editor = self.grid_size_of(true);
        // a terminal in an editor group (shown or in a background tab) fits that group's width
        let groups: Vec<Option<(usize, usize)>> = (0..self.group_count()).map(|k| self.grid_size_in(self.group_rects(k).2)).collect();
        let sizes: Vec<Option<(usize, usize)>> = self
            .terms
            .iter()
            .map(|t| match t.editor {
                true => self.find_tab(&term_key(t.id)).map_or(editor, |(k, _)| groups[k]),
                false => panel,
            })
            .collect();
        for (t, size) in self.terms.iter_mut().zip(sizes) {
            let Some((cols, rows)) = size else { continue };
            if t.screen.cols != cols || t.screen.rows != rows {
                // a shrink pushes top lines into a history that may be full
                let mark = t.screen.history_mark();
                t.screen.resize(cols, rows);
                t.screen.follow_history(mark, &mut t.scroll, &mut t.sel);
                if let Some(p) = &t.pty {
                    p.resize(cols as u16, rows as u16);
                }
            }
        }
    }

    /// Drains the output of every terminal (hidden ones keep running in the background).
    pub fn on_term_data(&mut self) {
        self.term_pending.store(false, Ordering::SeqCst);
        let log = std::env::var_os("DEVDECK_TERM_LOG");
        let mut any = false;
        // only output of a terminal on screen repaints: one in the background (a dev server, a
        // Claude Code session in another tab) must not repaint the window at its output rate
        let mut shown = vec![self.panel_term().filter(|_| self.terminal_visible()), self.editor_term()];
        // terminals shown in the other editor groups
        for k in (0..self.group_count()).filter(|&k| k != self.grp.cur) {
            if let MainView::Terminal(id) = self.group_shown(k) {
                shown.push(self.term_index(*id));
            }
        }
        let mut more = false;
        for (i, t) in self.terms.iter_mut().enumerate() {
            let mark = t.screen.history_mark();
            let mut exited = false;
            // a budget per message: a flood of output (cat of a big log) lets the window paint
            // and take input in between
            let mut budget = 1usize << 20;
            while let Ok(ev) = t.rx.try_recv() {
                if shown.contains(&Some(i)) {
                    any = true;
                }
                match ev {
                    TermEvent::Data(d) => {
                        if let Some(path) = &log {
                            use std::io::Write;
                            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
                                let _ = f.write_all(&d);
                            }
                        }
                        t.screen.feed(&d);
                        budget = budget.saturating_sub(d.len());
                    }
                    TermEvent::Exited => exited = true,
                }
                if budget == 0 {
                    more = true;
                    break;
                }
            }
            // a full-screen app has no history to be scrolled into
            if t.screen.in_alt_screen() {
                t.scroll = 0;
            }
            if !t.screen.replies.is_empty() {
                let r = std::mem::take(&mut t.screen.replies);
                if let Some(p) = &t.pty {
                    p.write(&r);
                }
            }
            if exited && t.exited.is_none() {
                let code = t.pty.as_ref().and_then(|p| p.exit_code());
                let msg = match code {
                    Some(c) => format!("The terminal process \"{}\" terminated with exit code: {c}.", t.shell.name),
                    None => format!("The terminal process \"{}\" terminated.", t.shell.name),
                };
                t.screen.feed(format!("\r\n\x1b[7m * {msg} Press any key to restart the terminal. \x1b[0m\r\n").as_bytes());
                t.exited = Some(msg);
                any = true;
            }
            // keep the viewport and the selection on the same text
            t.screen.follow_history(mark, &mut t.scroll, &mut t.sel);
        }
        if more && !self.term_pending.swap(true, Ordering::SeqCst) {
            unsafe {
                windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW(self.hwnd, WM_TERM, 0, 0);
            }
        }
        if any {
            self.invalidate();
        }
    }

    pub fn term_write(&mut self, data: &[u8]) {
        let Some(i) = self.term_target() else { return };
        if self.terms[i].exited.is_some() {
            self.restart_terminal(i);
            return;
        }
        let t = &mut self.terms[i];
        if let Some(p) = &t.pty {
            p.write(data);
        }
        t.scroll = 0;
        t.sel = None;
        self.invalidate();
    }

    pub fn term_paste(&mut self) {
        let Some(text) = win::get_clipboard(self.hwnd) else { return };
        let Some(i) = self.term_target() else { return };
        let bracketed = self.terms[i].screen.bracketed_paste;
        // VS Code's terminal.integrated.enableMultiLinePasteWarning ("auto"): several lines
        // into a shell that would run them one by one ask first
        let n = term::paste_warning_lines(&text, bracketed);
        if n == 0 || !self.st.terminal_paste_warning || self.terms[i].exited.is_some() {
            self.term_paste_text(&text);
            return;
        }
        let id = self.terms[i].id;
        let mut preview: Vec<&str> = text.lines().take(3).collect();
        if n > 3 {
            preview.push("...");
        }
        let detail = preview.join("\n");
        self.confirm(&format!("Are you sure you want to paste {n} lines of text into the terminal?"), &detail, &["Paste", "Paste as One Line", "Paste, Don't Ask Again"], move |app, choice| {
            // the terminal the text was pasted into, which gets the keyboard back
            let Some(k) = app.term_index(id) else { return };
            app.focus = Focus::Terminal;
            app.term_editor_focus = app.terms[k].editor;
            if !app.terms[k].editor {
                app.term_active = k;
            }
            if choice == 2 {
                app.st.terminal_paste_warning = false;
                app.st.save();
            }
            // "Paste as one line" drops the line breaks, as VS Code does
            app.term_paste_text(&if choice == 1 { text.replace(['\r', '\n'], "") } else { text });
        });
    }

    /// Pastes `text` into the terminal that gets input, in a bracketed paste when its shell
    /// asked for one.
    fn term_paste_text(&mut self, text: &str) {
        let text = text.replace("\r\n", "\r").replace('\n', "\r");
        let bracketed = self.term().map(|t| t.screen.bracketed_paste).unwrap_or(false);
        // ESC can't be in pasted text: an `ESC[201~` in it would end the paste early and run
        // the rest as typed commands
        let data = if bracketed { format!("\x1b[200~{}\x1b[201~", text.replace('\x1b', "")) } else { text };
        self.term_write(data.as_bytes());
    }

    pub fn term_selection_text(&self) -> Option<String> {
        let t = self.term()?;
        let (a, b) = t.sel?;
        let (s, e) = if a <= b { (a, b) } else { (b, a) };
        if s == e {
            return None;
        }
        // lines the terminal wrapped copy as one
        Some(t.screen.text(s, e))
    }

    pub fn term_copy(&mut self) -> bool {
        match self.term_selection_text() {
            Some(text) => {
                win::set_clipboard(self.hwnd, &text);
                if let Some(t) = self.term_mut() {
                    t.sel = None;
                }
                self.invalidate();
                true
            }
            None => false,
        }
    }

    /// Keyboard input while a terminal has focus. Returns true when handled.
    pub fn term_key(&mut self, vk: u16, ctrl: bool, shift: bool, alt: bool) -> bool {
        let in_editor = self.target_in_editor();
        if self.term_find_key(vk, ctrl, shift, alt) {
            return true;
        }
        // workbench shortcuts that win over the shell (like VS Code's defaults)
        let cmd = match (vk, ctrl, shift) {
            (0x50, true, true) | (0x70, false, false) => Some(Cmd::Palette),
            // VS Code's commandsToSkipShell has find: Ctrl+F opens the terminal's find widget
            (0x46, true, false) if !alt => Some(Cmd::TermFocusFind),
            (0x50, true, false) if !alt => Some(Cmd::GotoFile),
            (0xC0, true, false) if alt => Some(Cmd::NewTerminal),
            (0xC0, true, false) => Some(Cmd::ToggleTerminal),
            (0xC0, true, true) => Some(Cmd::ToggleEditorTerminal),
            (0x4D, true, true) => Some(Cmd::TogglePanelMax),
            (0x4A, true, false) => Some(Cmd::ToggleOutput),
            (0x47, true, true) => Some(Cmd::FocusCommit),
            (0x42, true, false) if !alt => Some(Cmd::ToggleSidebar),
            (0x45, true, true) => Some(Cmd::ShowExplorer),
            (0x46, true, true) => Some(Cmd::FindInFiles),
            (0x48, true, true) => Some(Cmd::ReplaceInFiles),
            (0x41, true, true) => Some(Cmd::ClaudeNew),
            (0x4F, true, true) => Some(Cmd::CodexNew),
            (0x55, true, true) => Some(Cmd::CursorNew),
            // editor groups: Ctrl+1..4 focus one, Ctrl+Alt+Left / Right move a terminal tab
            (0x31, true, false) if !alt => Some(Cmd::FocusGroup1),
            (0x32, true, false) if !alt => Some(Cmd::FocusGroup2),
            (0x33, true, false) if !alt => Some(Cmd::FocusGroup3),
            (0x34, true, false) if !alt => Some(Cmd::FocusGroup4),
            (0x25, true, false) if alt && in_editor => Some(Cmd::MoveEditorLeft),
            (0x27, true, false) if alt && in_editor => Some(Cmd::MoveEditorRight),
            (0x09, true, false) => Some(Cmd::QuickOpenRecentEditor),
            (0x09, true, true) => Some(Cmd::QuickOpenLeastRecentEditor),
            // Ctrl+W / Ctrl+F4 close a terminal tab like any other tab
            (0x57 | 0x73, true, false) if in_editor => Some(Cmd::CloseEditor),
            // Ctrl+Shift+W closes all editor tabs, from the panel too
            (0x57, true, true) => Some(Cmd::CloseAllEditors),
            // in an editor tab these switch editors, in the panel they switch terminals
            (0x22, true, false) => Some(if in_editor { Cmd::NextEditor } else { Cmd::FocusNextTerminal }),
            (0x21, true, false) => Some(if in_editor { Cmd::PrevEditor } else { Cmd::FocusPrevTerminal }),
            // F6 / Shift+F6: the next / previous part of the window
            (0x75, false, false) if !alt => Some(Cmd::FocusNextPart),
            (0x75, false, true) if !alt => Some(Cmd::FocusPrevPart),
            // zoom (Ctrl+= / Ctrl+- / Ctrl+0), which VS Code's commandsToSkipShell has too
            _ => crate::nav::zoom_key(vk, ctrl, alt),
        };
        // keys handled here must not also reach the shell as the WM_CHAR TranslateMessage queued
        // (Ctrl+B ^B, Ctrl+J LF, Ctrl+Shift+M CR...)
        if let Some(c) = cmd {
            win::drop_char(self.hwnd);
            self.exec(c);
            return true;
        }
        // no other key reaches the shell while the find widget's box has the keyboard
        if self.term_find_focused() {
            win::drop_char(self.hwnd);
            return true;
        }
        if ctrl && vk == 0x43 && (shift || self.term().map(|t| t.sel.is_some()).unwrap_or(false)) {
            // Ctrl+C copies when there is a selection, Ctrl+Shift+C always copies
            if self.term_copy() || shift {
                win::drop_char(self.hwnd);
                return true;
            }
        }
        if (ctrl && vk == 0x56) || (shift && vk == 0x2D) {
            win::drop_char(self.hwnd);
            self.term_paste();
            return true;
        }
        // xterm keys the character messages cannot tell apart
        let seq: Option<&[u8]> = match vk {
            // Shift+Tab: back-tab (Claude Code / Codex / Cursor Agent mode cycling, PSReadLine completion)
            0x09 if shift && !ctrl => Some(b"\x1b[Z"),
            // Shift+Enter: a new line in the prompt, as Claude Code's /terminal-setup binds it
            // (Codex reads it as Alt+Enter, which inserts a new line there too)
            0x0D if shift && !ctrl && !alt && self.term().is_some_and(|t| term::is_agent(&t.shell.name)) => Some(b"\x1b\r"),
            0x20 if ctrl && !shift && !alt => Some(b"\0"),
            _ => None,
        };
        if let Some(seq) = seq {
            win::drop_char(self.hwnd);
            self.term_write(seq);
            return true;
        }
        if shift && !ctrl && !alt && (vk == 0x21 || vk == 0x22) {
            let page = self.term().map(|t| t.screen.rows).unwrap_or(10);
            self.term_scroll_by(if vk == 0x21 { page as i32 } else { -(page as i32) });
            return true;
        }
        // VS Code's scroll keys: Ctrl+Home / Ctrl+End to the top / bottom of the scrollback,
        // Ctrl+Alt+PageUp / PageDown a line; a full-screen app (alternate screen) keeps them
        let alt_screen = self.term().map(|t| t.screen.in_alt_screen()).unwrap_or(true);
        let scroll = match (vk, ctrl, shift, alt) {
            (0x24, true, false, false) => Some(i32::MAX / 2),
            (0x23, true, false, false) => Some(-(i32::MAX / 2)),
            (0x21, true, false, true) => Some(1),
            (0x22, true, false, true) => Some(-1),
            _ => None,
        };
        if let Some(lines) = scroll.filter(|_| !alt_screen) {
            win::drop_char(self.hwnd);
            self.term_scroll_by(lines);
            return true;
        }
        let app_cursor = self.term().map(|t| t.screen.app_cursor).unwrap_or(false);
        if let Some(seq) = term::key_sequence(vk, ctrl, shift, alt, app_cursor) {
            self.term_write(&seq);
            return true;
        }
        false
    }

    pub fn term_char(&mut self, ch: u16, alt: bool) {
        let s: String = if (0xD800..0xDC00).contains(&ch) {
            self.term_surrogate = ch;
            return;
        } else if (0xDC00..0xE000).contains(&ch) {
            let hi = std::mem::take(&mut self.term_surrogate);
            String::from_utf16_lossy(&[hi, ch])
        } else if ch == 0x08 {
            // Backspace (WM_CHAR 0x08) sends DEL like xterm; Ctrl+H (also 0x08) stays ^H
            let backspace = unsafe { windows_sys::Win32::UI::Input::KeyboardAndMouse::GetKeyState(0x08) } < 0;
            if backspace { "\x7f" } else { "\x08" }.into()
        } else if ch == 0x7F {
            // Ctrl+Backspace (WM_CHAR 0x7F) sends ^H like xterm.js: deletes a word in shells
            "\x08".into()
        } else {
            String::from_utf16_lossy(&[ch])
        };
        if self.term_find_focused() {
            if !alt {
                s.chars().for_each(|c| self.term_find_char(c));
            }
            return;
        }
        let mut data = Vec::new();
        if alt {
            data.push(0x1b);
        }
        data.extend_from_slice(s.as_bytes());
        self.term_write(&data);
    }

    /// Scrolls the terminal that gets input.
    pub fn term_scroll_by(&mut self, lines: i32) {
        if let Some(i) = self.term_target() {
            self.term_scroll_at(i, lines);
        }
    }

    /// Mouse wheel over terminal `i` at `x`, `y`: the Windows setting's lines a notch, and the part of a line that
    /// small (touchpad) deltas add up to is kept for the next one. An application that tracks
    /// the mouse gets a wheel button per notch instead (Shift+wheel still scrolls the history).
    pub fn term_wheel(&mut self, i: usize, delta: i32, x: i32, y: i32) {
        if self.terms.get(i).is_some_and(|t| t.screen.mouse != 0) && !crate::key_down(windows_sys::Win32::UI::Input::KeyboardAndMouse::VK_SHIFT) {
            let t = &mut self.terms[i];
            if (t.wheel_acc > 0) != (delta > 0) {
                t.wheel_acc = 0;
            }
            t.wheel_acc = t.wheel_acc.saturating_add(delta);
            let notches = t.wheel_acc / 120;
            t.wheel_acc %= 120;
            for _ in 0..notches.unsigned_abs().min(10) {
                self.term_mouse_report(i, x, y, if notches > 0 { 64 } else { 65 }, false);
            }
            return;
        }
        let Some(t) = self.terms.get_mut(i) else { return };
        // the Windows setting's lines a notch (a screen less a line for "one screen at a time")
        let per_notch = win::wheel_scroll_lines().unwrap_or((t.screen.rows as i32 - 1).max(1));
        let lines = term::wheel_lines(&mut t.wheel_acc, delta, per_notch);
        if lines != 0 {
            self.term_scroll_at(i, lines);
        }
    }

    /// Scrolls terminal `i` through its history (`lines` > 0 goes up).
    pub fn term_scroll_at(&mut self, i: usize, lines: i32) {
        let Some(t) = self.terms.get_mut(i) else { return };
        if t.screen.in_alt_screen() {
            // full-screen apps (less, vim...) get arrow keys instead
            let seq: &[u8] = if lines > 0 { b"\x1b[A" } else { b"\x1b[B" };
            let n = lines.unsigned_abs().min(10);
            let data: Vec<u8> = seq.repeat(n as usize);
            if let Some(p) = &t.pty {
                p.write(&data);
            }
            return;
        }
        let max = t.screen.scrollback.len() as i32;
        t.scroll = (t.scroll as i32 + lines).clamp(0, max) as usize;
        self.invalidate();
    }

    /// The terminal under client point `x`, `y` (by the last paint's hit areas).
    fn term_under(&self, x: i32, y: i32) -> Option<usize> {
        match self.hit_test(x, y) {
            Hit::TermBody => self.panel_term(),
            Hit::EditorTerm => self.editor_term(),
            _ => None,
        }
    }

    /// The cell of terminal `i`'s grid under client point `x`, `y`, as (col, row) counted from
    /// 1 and kept inside the grid (a drag goes on outside it).
    fn term_grid_cell(&self, i: usize, x: i32, y: i32) -> (usize, usize) {
        let t = &self.terms[i];
        let r = self.term_rect_of(t.editor);
        let (cw, ch) = self.term_cell();
        let col = ((x - r.left).max(0) / cw) as usize;
        let row = ((y - r.top).max(0) / ch) as usize;
        (col.min(t.screen.cols - 1) + 1, row.min(t.screen.rows - 1) + 1)
    }

    /// Reports mouse event `code` (see `term::mouse_report`) at `x`, `y`, with the Alt and Ctrl
    /// state, to the application in terminal `i`; true when its mouse mode reports it.
    fn term_mouse_report(&mut self, i: usize, x: i32, y: i32, code: u8, release: bool) -> bool {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{VK_CONTROL, VK_MENU};
        let (col, row) = self.term_grid_cell(i, x, y);
        let mods = if crate::key_down(VK_MENU) { 8 } else { 0 } | if crate::key_down(VK_CONTROL) { 16 } else { 0 };
        let t = &mut self.terms[i];
        let Some(data) = term::mouse_report(t.screen.mouse, t.screen.mouse_enc, code | mods, col, row, release) else { return false };
        t.mouse_cell = (col, row);
        if let Some(p) = &t.pty {
            p.write(&data);
        }
        true
    }

    /// Mouse button `button` (0 left, 1 middle, 2 right) pressed (`down`) or released at `x`, `y`.
    /// When the application in the terminal there tracks the mouse (DECSET 1000 / 1002 / 1003,
    /// as tmux, vim or htop turn on) it gets the button instead of a selection, a paste or a
    /// menu; Shift keeps the click for selecting, like xterm and VS Code. True when the button
    /// went to the application. A press also takes the keyboard from the find widget's box.
    pub fn term_mouse_button(&mut self, x: i32, y: i32, button: u8, down: bool, shift: bool) -> bool {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
        if !down {
            // the release goes where the press went, wherever the pointer is now
            let Some(i) = self.terms.iter().position(|t| t.mouse_btn == Some(button)) else { return false };
            self.terms[i].mouse_btn = None;
            if button != 0 {
                unsafe {
                    ReleaseCapture();
                }
            }
            self.term_mouse_report(i, x, y, button, true);
            return true;
        }
        let Some(i) = self.term_under(x, y) else { return false };
        if let Some(f) = self.terms[i].find.as_mut() {
            f.focused = false;
        }
        if self.terms[i].screen.mouse == 0 || shift {
            return false;
        }
        if button != 0 {
            // (the left button's press already took the keyboard and the mouse)
            self.focus = Focus::Terminal;
            self.term_editor_focus = self.terms[i].editor;
            unsafe {
                SetFocus(self.hwnd);
                SetCapture(self.hwnd);
            }
        }
        self.terms[i].mouse_btn = Some(button);
        self.term_mouse_report(i, x, y, button, false);
        self.invalidate();
        true
    }

    /// The pointer moved to `x`, `y`: an application tracking motion gets it once per cell
    /// (DECSET 1002 while a button it got is down, 1003 always, and not while Shift selects).
    pub fn term_mouse_motion(&mut self, x: i32, y: i32) {
        if self.terms.iter().all(|t| t.mouse_btn.is_none() && t.screen.mouse != 1003) {
            return;
        }
        let (i, button) = match self.terms.iter().position(|t| t.mouse_btn.is_some()) {
            Some(i) => (i, self.terms[i].mouse_btn.unwrap_or(0)),
            None => {
                if self.drag.is_some() || crate::key_down(windows_sys::Win32::UI::Input::KeyboardAndMouse::VK_SHIFT) {
                    return;
                }
                let Some(i) = self.term_under(x, y) else { return };
                (i, 3)
            }
        };
        if self.term_grid_cell(i, x, y) != self.terms[i].mouse_cell {
            self.term_mouse_report(i, x, y, 32 + button, false);
        }
    }

    /// The terminal's own commands, which run without a repository too; false for the others.
    pub fn term_exec(&mut self, c: Cmd) -> bool {
        match c {
            Cmd::TermFocusFind => self.term_find_open(),
            Cmd::TermFindNext | Cmd::TermFindPrev => match self.term_target() {
                Some(i) if self.terms[i].find.as_ref().is_some_and(|f| f.open) => self.term_find_move(i, c == Cmd::TermFindPrev),
                _ => self.term_find_open(),
            },
            Cmd::RunSelectedText => self.run_selected_text(),
            // undoes "Paste, Don't Ask Again" of the multi-line paste warning
            Cmd::AskBeforeMultiLinePaste => {
                self.st.terminal_paste_warning = true;
                self.st.save();
                self.info("Pasting several lines into a terminal will ask again first.");
            }
            _ => return false,
        }
        self.invalidate();
        true
    }

    /// "Terminal: Run Selected Text In Active Terminal": runs the editor's selection, or the
    /// caret's line without one, in the panel's active terminal (a new one when there is none),
    /// which is shown; the keyboard stays in the editor, like VS Code.
    pub fn run_selected_text(&mut self) {
        let MainView::File(f) = &self.view else {
            self.info("There is no active editor to run text from.");
            return;
        };
        let text = f.selected_text().unwrap_or_else(|| f.lines[f.ed.cur.0.min(f.lines.len() - 1)].clone());
        let focus = self.focus;
        self.show_terminal(false);
        let Some(i) = self.panel_term() else { return };
        if self.terms[i].exited.is_some() {
            self.restart_terminal(i);
        }
        let t = &mut self.terms[i];
        if let Some(p) = &t.pty {
            p.write(&term::run_input(&text, t.screen.bracketed_paste));
        }
        t.scroll = 0;
        t.sel = None;
        self.focus = focus;
        self.invalidate();
    }

    /// Absolute (line, col) under a client point, in the terminal that gets input.
    pub fn term_pos_at(&self, x: i32, y: i32) -> Option<(usize, usize)> {
        let t = self.term()?;
        let r = self.term_rect();
        let (cw, ch) = self.term_cell();
        let col = ((x - r.left).max(0) / cw).min(t.screen.cols as i32) as usize;
        let row = ((y - r.top).max(0) / ch).min(t.screen.rows as i32 - 1) as usize;
        let top = t.screen.total_lines() - t.screen.rows - t.scroll.min(t.screen.scrollback.len());
        Some((top + row, col))
    }

    pub fn term_select_word(&mut self, x: i32, y: i32) {
        let Some((line, col)) = self.term_pos_at(x, y) else { return };
        self.term_dbl = Some((unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetMessageTime() } as u32, line));
        let Some(t) = self.term_mut() else { return };
        let Some(l) = t.screen.line(line) else { return };
        let is_word = |c: char| !c.is_whitespace() && !"\"'()[]{}<>|,;`".contains(c);
        if col >= l.len() || !is_word(l[col].ch) {
            return;
        }
        let mut s = col;
        while s > 0 && is_word(l[s - 1].ch) {
            s -= 1;
        }
        let mut e = col;
        while e < l.len() && is_word(l[e].ch) {
            e += 1;
        }
        t.sel = Some(((line, s), (line, e)));
        self.invalidate();
    }

    /// A click on terminal line `line` soon after a double-click on it (a triple click): selects
    /// the line. True when it was one.
    pub fn term_triple_click(&mut self, line: usize) -> bool {
        let now = unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetMessageTime() } as u32;
        let triple = matches!(self.term_dbl.take(), Some((t, l)) if l == line && now.wrapping_sub(t) <= unsafe { windows_sys::Win32::UI::Input::KeyboardAndMouse::GetDoubleClickTime() });
        if !triple {
            return false;
        }
        let Some(t) = self.term_mut() else { return false };
        let Some(n) = t.screen.line(line).map(|l| l.len()) else { return false };
        t.sel = Some(((line, 0), (line, n)));
        self.invalidate();
        true
    }

    /// Title for terminal `i`: its name, plus the title the shell set when that says more.
    pub fn term_display_name(&self, i: usize) -> String {
        let Some(t) = self.terms.get(i) else { return "Terminal".into() };
        let title = t.screen.title.trim();
        // shells often set the title to their own executable path; show the profile name then
        let is_path = title.to_ascii_lowercase().ends_with(".exe") || title.contains(":\\");
        if title.is_empty() || is_path || t.custom_name.is_some() {
            t.name().to_string()
        } else {
            format!("{} \u{2022} {}", t.name(), title)
        }
    }

    // ------------------------------------------------------------- painting

    fn term_color(&self, c: Color, fg: bool, flags: u8, bg_default: u32) -> u32 {
        match c {
            Color::Default => {
                if fg {
                    self.t.fg
                } else {
                    bg_default
                }
            }
            Color::Idx(i) => {
                let i = if fg && flags & BOLD != 0 && i < 8 { i + 8 } else { i };
                term::ansi_color(i, self.t.dark)
            }
            Color::Rgb(r, g, b) => crate::theme::hex(((r as u32) << 16) | ((g as u32) << 8) | b as u32),
        }
    }

    /// Paints the panel's terminal and its tab list.
    pub fn paint_terminal(&mut self, g: &Gfx) {
        let area = self.term_area_of(false);
        self.hits.push((area, Hit::TermBody));
        self.paint_term_tabs(g);
        let focused = self.focus == Focus::Terminal && !self.term_editor_focus && unsafe { GetFocus() } == self.hwnd;
        match self.panel_term() {
            Some(i) => {
                // new output may have moved the find widget's matches
                self.term_find_update(i);
                self.paint_term_session(g, i, false, focused);
                self.paint_term_find(g, false);
            }
            None => g.text_in(&self.term_rect_of(false), "Starting terminal...", self.fonts.ui, self.t.fg_dim, win::DT_LINE),
        }
    }

    /// Paints terminal `i` in the editor area.
    pub fn paint_editor_terminal(&mut self, g: &Gfx, i: usize) {
        let area = self.term_area_of(true);
        self.hits.push((area, Hit::EditorTerm));
        let focused = self.focus == Focus::Terminal && self.term_editor_focus && unsafe { GetFocus() } == self.hwnd;
        self.term_find_update(i);
        self.paint_term_session(g, i, true, focused);
        // the find widget's box is placed in the active editor group
        if !self.in_other_group() {
            self.paint_term_find(g, true);
        }
    }

    fn paint_term_session(&self, g: &Gfx, i: usize, editor: bool, focused: bool) {
        let Some(t) = self.terms.get(i) else { return };
        // the keyboard is in the find widget's box: the cursor shows as unfocused
        let focused = focused && !t.find.as_ref().is_some_and(|f| f.open && f.focused);
        let area = self.term_area_of(editor);
        let r = self.term_rect_of(editor);
        let bg_default = if editor { self.t.editor } else { self.t.sidebar };
        let (cw, chh) = self.term_cell();
        let sc = &t.screen;
        let scroll = t.scroll.min(sc.scrollback.len());
        let top = sc.total_lines() - sc.rows - scroll;
        let sel = t.sel.map(|(a, b)| if a <= b { (a, b) } else { (b, a) });
        let saved = g.clip(&area);
        let sel_bg = if self.t.dark { crate::theme::hex(0x264F78) } else { crate::theme::hex(0xADD6FF) };
        let mut run: Vec<char> = Vec::with_capacity(sc.cols);
        // the find widget's matches and its current one
        let tf = t.find.as_ref().filter(|f| f.open && !f.matches.is_empty());
        let cur = tf.and_then(|f| f.current(sc.trimmed));
        let mut found: Vec<(usize, usize, bool)> = Vec::new();
        for row in 0..sc.rows {
            let li = top + row;
            let Some(line) = sc.line(li) else { continue };
            let y = r.top + row as i32 * chh;
            // the matches on this row, as (start col, end col, current)
            found.clear();
            if let Some(f) = tf {
                let m = &f.matches;
                for &(a, b) in m[m.partition_point(|x| x.1 <= (li, 0))..].iter().take_while(|x| x.0 < (li + 1, 0)) {
                    found.push((if a.0 == li { a.1 } else { 0 }, if b.0 == li { b.1 } else { usize::MAX }, Some((a, b)) == cur));
                }
            }
            let hl = |col: usize| found.iter().find(|f| col >= f.0 && col < f.1).map(|f| f.2);
            let mut c = 0usize;
            while c < sc.cols {
                let cell = line.get(c).copied().unwrap_or_default();
                let in_sel = |col: usize| sel.map(|(s, e)| (li, col) >= s && (li, col) < e && s != e).unwrap_or(false);
                let selected = in_sel(c);
                let lit = hl(c);
                // collect a run of cells with identical attributes
                run.clear();
                let start = c;
                while c < sc.cols {
                    let cc = line.get(c).copied().unwrap_or_default();
                    let marks = sc.has_marks(&cc);
                    if cc.fg != cell.fg || cc.bg != cell.bg || cc.flags != cell.flags || in_sel(c) != selected || hl(c) != lit || (c > start && marks) {
                        break;
                    }
                    run.push(cc.ch);
                    c += 1;
                    // a char with combining marks is drawn on its own, followed by them, so text
                    // shaping places them on it; they draw in its cells
                    if marks {
                        if line.get(c).is_some_and(|n| n.ch == '\0') {
                            run.push('\0');
                            c += 1;
                        }
                        run.extend(sc.mark(&cc).chars());
                        break;
                    }
                }
                let (mut fg, mut bg) = (self.term_color(cell.fg, true, cell.flags, bg_default), self.term_color(cell.bg, false, cell.flags, bg_default));
                if cell.flags & INVERSE != 0 {
                    std::mem::swap(&mut fg, &mut bg);
                }
                if cell.flags & DIM != 0 {
                    fg = crate::theme::blend_colorref(bg, fg, 0.6);
                }
                if selected {
                    bg = sel_bg;
                } else if let Some(current) = lit {
                    bg = if current { self.t.find_current } else { self.t.find_match };
                }
                let x = r.left + start as i32 * cw;
                let run_rect = rect(x, y, r.left + c as i32 * cw, y + chh);
                if bg != bg_default {
                    g.fill(&run_rect, bg);
                }
                if run.iter().any(|ch| *ch != ' ') {
                    g.text_cells(x, y, &run, cw, self.fonts.mono, fg, &run_rect);
                }
                if cell.flags & UNDERLINE != 0 {
                    g.hline(run_rect.left, run_rect.right, y + chh - 2, fg);
                }
            }
        }
        // the link under the pointer while Ctrl is held, on each row of a link the terminal wrapped
        if let Some(l) = self.link.filter(|l| l.at == crate::link::At::Term(t.id)) {
            for li in l.line.max(top)..=l.end.min(top + sc.rows - 1) {
                let s = if li == l.line { l.s } else { 0 };
                let e = if li == l.end { l.e } else { sc.line(li).map_or(0, |x| x.len()) };
                g.hline(r.left + s as i32 * cw, r.left + e as i32 * cw, r.top + (li - top) as i32 * chh + chh - 2, self.t.fg);
            }
        }
        // cursor
        if sc.cursor_visible && scroll == 0 && t.exited.is_none() {
            let x = r.left + sc.cx as i32 * cw;
            let y = r.top + sc.cy as i32 * chh;
            // on a wide char the cursor covers both its cells
            let wide = sc.lines[sc.cy].get(sc.cx + 1).is_some_and(|c| c.ch == '\0');
            let cr = rect(x, y, x + if wide { 2 * cw } else { cw }, y + chh);
            if focused {
                let cell = sc.lines[sc.cy].get(sc.cx).copied().unwrap_or_default();
                g.fill(&cr, self.t.fg);
                if cell.ch != ' ' || sc.has_marks(&cell) {
                    let chars: Vec<char> = std::iter::once(cell.ch).chain(sc.mark(&cell).chars()).collect();
                    g.text_cells(x, y, &chars, cw, self.fonts.mono, bg_default, &cr);
                }
            } else {
                g.frame(&cr, self.t.fg);
            }
        }
        g.unclip(saved);
        // scrollbar for history
        let total = sc.total_lines() as i32;
        let rows = sc.rows as i32;
        if total > rows {
            let h = rh(&area);
            let th = ((h as f32 * rows as f32 / total as f32) as i32).max(self.s(20));
            let pos = total - rows - scroll as i32;
            let ty = area.top + ((h - th) as f32 * pos as f32 / (total - rows) as f32) as i32;
            g.fill(&rect(area.right - self.s(10), ty, area.right, ty + th), self.t.scroll_thumb);
        }
        // the find matches on the scroll bar, like the editor's
        if let Some(f) = tf.filter(|_| total > 0) {
            let (h, mh) = (rh(&area) as i64, self.s(2).max(2));
            let mut last = i32::MIN;
            for &((l, _), _) in &f.matches {
                let y = area.top + ((l as i64 * 2 + 1) * h / (total as i64 * 2)) as i32;
                if y != last {
                    last = y;
                    g.fill(&rect(area.right - self.s(6), y - mh / 2, area.right, y - mh / 2 + mh), self.t.find_mark);
                }
            }
        }
    }

    /// Tab list on the right of the panel (only with two or more panel terminals).
    fn paint_term_tabs(&mut self, g: &Gfx) {
        if self.panel_term_count() < 2 {
            return;
        }
        let tr = self.term_tabs_rect();
        g.vline(tr.left, tr.top, tr.bottom, self.t.border);
        let rh22 = self.s(22);
        let focused = self.focus == Focus::Terminal && !self.term_editor_focus && unsafe { GetFocus() } == self.hwnd;
        let saved = g.clip(&tr);
        let names: Vec<(usize, String, bool)> = self.terms.iter().enumerate().filter(|(_, t)| !t.editor).map(|(k, t)| (k, t.name().to_string(), t.exited.is_some())).collect();
        for (n, (i, name, exited)) in names.into_iter().enumerate() {
            let row = rect(tr.left + 1, tr.top + n as i32 * rh22, tr.right, tr.top + (n as i32 + 1) * rh22);
            if row.top >= tr.bottom {
                break;
            }
            let active = i == self.term_active;
            let hovered = matches!(self.hover, Hit::TermTab(x) | Hit::TermTabKill(x) if x == i);
            if active {
                g.fill(&row, if focused { self.t.sel } else { self.t.sel_inactive });
            } else if hovered {
                g.fill(&row, self.t.hover);
            }
            self.hits.push((row, Hit::TermTab(i)));
            let fg = if exited { self.t.fg_dim } else { self.t.fg };
            g.icon(&rect(row.left + self.s(8), row.top, row.left + self.s(26), row.bottom), '\u{E756}', self.fonts.icon_small, fg);
            let kill_w = if hovered || active { self.s(24) } else { 0 };
            g.text_in(&rect(row.left + self.s(30), row.top, row.right - self.s(6) - kill_w, row.bottom), &name, self.fonts.small, fg, win::DT_LINE);
            if kill_w > 0 {
                let kr = rect(row.right - self.s(24), row.top + self.s(1), row.right - self.s(4), row.bottom - self.s(1));
                let hit = Hit::TermTabKill(i);
                if self.hover == hit {
                    g.round_rect(&kr, self.s(5), self.t.toolbar_hover, None);
                }
                g.icon(&kr, '\u{E74D}', self.fonts.icon_small, self.t.fg);
                self.hits.push((kr, hit));
            }
        }
        g.unclip(saved);
    }
}
