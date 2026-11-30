//! Find in a terminal (VS Code's terminal find widget, `workbench.action.terminal.focusFind`):
//! a box over the top right of the terminal that searches its history and screen, lines the
//! terminal wrapped joined into one, with Match Case / Whole Word / Regular Expression, an
//! "N of M" count, every match highlighted and the current one scrolled into view.
//!
//! It searches with the editor's find engine (`find::Search`). Its input box is drawn here, not
//! an EDIT control: the terminal keeps the keyboard and hands its keys to the box while the box
//! has the focus, so no child window has to follow the terminal between the panel and tabs.

use windows_sys::Win32::Foundation::RECT;
use windows_sys::Win32::Graphics::Gdi::DT_CENTER;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetFocus, SetFocus};

use crate::app::*;
use crate::find::Search;
use crate::term::Span;
use crate::theme::blend_colorref;
use crate::win::{self, rect, rh, rw, xywh, Gfx, DT_LINE};

/// Most matches found and highlighted, like xterm.js's search highlight limit.
const LIMIT: usize = 1000;

/// `Hit::Find` values of the widget: `TF_BASE + TF_EDITOR` (the terminal in the editor area)
/// + one of the parts below, apart from the editor find widget's `find::F_*`.
pub const TF_BASE: u8 = 32;
pub const TF_EDITOR: u8 = 16;
pub const TF_INPUT: u8 = 0;
const TF_CASE: u8 = 1;
const TF_WORD: u8 = 2;
const TF_REGEX: u8 = 3;
const TF_PREV: u8 = 4;
const TF_NEXT: u8 = 5;
const TF_CLOSE: u8 = 6;
/// The input boxes of the panel's and the editor area's widget (an I-beam pointer).
pub const TF_PANEL_INPUT: u8 = TF_BASE + TF_INPUT;
pub const TF_EDITOR_INPUT: u8 = TF_BASE + TF_EDITOR + TF_INPUT;

#[derive(Default)]
pub struct TermFind {
    pub open: bool,
    /// The input box has the keyboard (else the terminal itself has it).
    pub focused: bool,
    pub query: String,
    /// Caret in `query`, in chars; `all`: the whole query is selected (typing replaces it).
    caret: usize,
    all: bool,
    pub case: bool,
    pub word: bool,
    pub regex: bool,
    /// Why the regular expression is invalid.
    error: Option<String>,
    search: Option<Search>,
    /// `search` and `error` follow the query and the options.
    compiled: bool,
    /// The matches (at most LIMIT, in order) and whether there were more.
    pub matches: Vec<Span>,
    pub capped: bool,
    /// (text version, history trimmed count, alt screen) the matches were found for.
    key: Option<(u64, u64, bool)>,
    /// The current match, and the history trimmed count its lines are counted from.
    pub cur: Option<(Span, u64)>,
}

impl TermFind {
    /// The current match with its lines counted as they are now (`trimmed`: the screen's count).
    pub fn current(&self, trimmed: u64) -> Option<Span> {
        let ((a, b), t) = self.cur?;
        let d = trimmed.checked_sub(t)? as usize;
        (a.0 >= d).then(|| ((a.0 - d, a.1), (b.0 - d, b.1)))
    }

    fn set_query(&mut self, q: String) {
        self.caret = q.chars().count();
        self.query = q;
        self.compiled = false;
        self.all = false;
    }

    /// Edits the query with the char `ch` typed or a key; true when the query changed.
    fn edit(&mut self, ch: Option<char>, key: u16, ctrl: bool) -> bool {
        let mut chars: Vec<char> = self.query.chars().collect();
        if self.all && (ch.is_some() || matches!(key, 0x08 | 0x2E)) {
            chars.clear();
            self.caret = 0;
        }
        self.all = false;
        let n = chars.len();
        self.caret = self.caret.min(n);
        let word_start = |c: &[char], mut i: usize| {
            while i > 0 && c[i - 1] == ' ' {
                i -= 1;
            }
            while i > 0 && c[i - 1] != ' ' {
                i -= 1;
            }
            i
        };
        match (ch, key) {
            (Some(c), _) => {
                chars.insert(self.caret, c);
                self.caret += 1;
            }
            (None, 0x08) if self.caret > 0 => {
                let s = if ctrl { word_start(&chars, self.caret) } else { self.caret - 1 };
                chars.drain(s..self.caret);
                self.caret = s;
            }
            (None, 0x2E) if self.caret < n => {
                chars.remove(self.caret);
            }
            (None, 0x25) => self.caret = if ctrl { word_start(&chars, self.caret) } else { self.caret.saturating_sub(1) },
            (None, 0x27) => self.caret = (self.caret + 1).min(n),
            (None, 0x24) => self.caret = 0,
            (None, 0x23) => self.caret = n,
            _ => {}
        }
        let q: String = chars.into_iter().collect();
        if q == self.query {
            return false;
        }
        self.query = q;
        self.compiled = false;
        true
    }
}

impl App {
    /// The terminal in the editor area (`editor`) or the panel's, if it shows its find widget.
    fn term_find_session(&self, editor: bool) -> Option<usize> {
        let i = if editor { self.editor_term()? } else { self.panel_term().filter(|_| self.terminal_visible())? };
        self.terms[i].find.as_ref().is_some_and(|f| f.open).then_some(i)
    }

    /// Whether the find widget of the terminal that gets input has the keyboard.
    pub fn term_find_focused(&self) -> bool {
        self.term().and_then(|t| t.find.as_ref()).is_some_and(|f| f.open && f.focused)
    }

    /// Ctrl+F in a terminal, "Terminal: Focus Find": opens the widget of the terminal that gets
    /// input with the keyboard in it, its query selected (or seeded with the selection, when it
    /// is on one line), and finds from the bottom up.
    pub fn term_find_open(&mut self) {
        if self.term_target().is_none() {
            self.show_terminal(true);
        }
        let Some(i) = self.term_target() else { return };
        let seed = self.term_selection_text().filter(|s| !s.contains('\n') && !s.trim().is_empty());
        self.focus = Focus::Terminal;
        unsafe {
            SetFocus(self.hwnd);
        }
        let t = &mut self.terms[i];
        let f = t.find.get_or_insert_with(Default::default);
        f.open = true;
        f.focused = true;
        if let Some(s) = seed {
            f.set_query(if f.regex { crate::find::escape_regex(&s) } else { s });
            t.sel = None;
        }
        f.caret = f.query.chars().count();
        f.all = true;
        self.term_find_research(i);
        self.invalidate();
    }

    /// Escape: hides the widget; the keyboard goes back to the terminal.
    pub fn term_find_close(&mut self, i: usize) {
        if let Some(f) = self.terms.get_mut(i).and_then(|t| t.find.as_mut()) {
            f.open = false;
            f.focused = false;
            // the query and options stay for the next time, the matches go
            f.matches = Vec::new();
            f.key = None;
            f.cur = None;
        }
        self.invalidate();
    }

    /// Brings the matches of terminal `i` up to date with its query, options and text.
    pub fn term_find_update(&mut self, i: usize) {
        let Some(t) = self.terms.get_mut(i) else { return };
        let Some(f) = t.find.as_mut().filter(|f| f.open) else { return };
        if !f.compiled {
            f.compiled = true;
            f.key = None;
            (f.search, f.error) = match Search::new(&f.query, f.case, f.word, f.regex) {
                Ok(s) => (s, None),
                Err(e) => (None, Some(e)),
            };
        }
        let sc = &t.screen;
        let key = (sc.version, sc.trimmed, sc.in_alt_screen());
        if f.key == Some(key) {
            return;
        }
        f.key = Some(key);
        (f.matches, f.capped) = match &mut f.search {
            Some(s) => sc.find(s, LIMIT),
            None => (Vec::new(), false),
        };
    }

    /// After the query or an option changed: like VS Code, the current match stays when it
    /// still matches, else the last match (the newest output) becomes current.
    fn term_find_research(&mut self, i: usize) {
        self.term_find_update(i);
        let t = &self.terms[i];
        let Some(f) = t.find.as_ref() else { return };
        let keep = f.current(t.screen.trimmed).filter(|c| f.matches.binary_search(c).is_ok());
        let pick = keep.or_else(|| f.matches.last().copied());
        self.term_find_select(i, pick);
    }

    /// Makes `m` the current match of terminal `i` and scrolls it into view.
    fn term_find_select(&mut self, i: usize, m: Option<Span>) {
        let t = &mut self.terms[i];
        let trimmed = t.screen.trimmed;
        let Some(f) = t.find.as_mut() else { return };
        f.cur = m.map(|m| (m, trimmed));
        if let Some((a, _)) = m {
            let sc = &t.screen;
            let top = sc.total_lines() - sc.rows - t.scroll.min(sc.scrollback.len());
            if !sc.in_alt_screen() && (a.0 < top || a.0 >= top + sc.rows) {
                // centered, like the editor's find
                let want_top = a.0.saturating_sub(sc.rows / 2);
                t.scroll = (sc.total_lines() - sc.rows).saturating_sub(want_top).min(sc.scrollback.len());
            }
        }
        self.invalidate();
    }

    /// Enter / Shift+F3 (`up`): the match above the current one, like VS Code's terminal find
    /// (its newest output is at the bottom); Shift+Enter / F3: the one below. Both wrap around.
    pub fn term_find_move(&mut self, i: usize, up: bool) {
        self.term_find_update(i);
        let t = &self.terms[i];
        let Some(f) = t.find.as_ref() else { return };
        let m = &f.matches;
        if m.is_empty() {
            return;
        }
        let next = match f.current(t.screen.trimmed) {
            Some(c) => {
                let k = m.partition_point(|x| *x < c);
                if up {
                    if k == 0 { m[m.len() - 1] } else { m[k - 1] }
                } else {
                    let k = if m.get(k) == Some(&c) { k + 1 } else { k };
                    *m.get(k).unwrap_or(&m[0])
                }
            }
            None => m[m.len() - 1],
        };
        self.term_find_select(i, Some(next));
    }

    /// "3 of 17", "No results" (nothing with no query or an invalid one).
    fn term_find_count(f: &TermFind, trimmed: u64) -> String {
        if f.query.is_empty() || f.error.is_some() {
            return String::new();
        }
        if f.matches.is_empty() {
            return "No results".into();
        }
        let total = if f.capped { format!("{LIMIT}+") } else { f.matches.len().to_string() };
        match f.current(trimmed).and_then(|c| f.matches.binary_search(&c).ok()) {
            Some(k) => format!("{} of {total}", k + 1),
            None => format!("? of {total}"),
        }
    }

    /// Keys while the terminal that gets input has its find widget open; true when handled.
    /// Escape closes it (from the terminal too, like VS Code), F3 / Shift+F3 move; the other
    /// keys go to the input box while it has the keyboard, and never reach the shell then.
    pub fn term_find_key(&mut self, vk: u16, ctrl: bool, shift: bool, alt: bool) -> bool {
        let Some(i) = self.term_target() else { return false };
        let Some(f) = self.terms[i].find.as_ref().filter(|f| f.open) else { return false };
        let focused = f.focused;
        match vk {
            // (Escape's char must not reach the shell after the widget closed)
            0x1B if !ctrl && !alt => {
                win::drop_char(self.hwnd);
                self.term_find_close(i);
                return true;
            }
            0x72 if !ctrl && !alt => {
                self.term_find_move(i, shift);
                return true;
            }
            _ if !focused => return false,
            _ => {}
        }
        let f = self.terms[i].find.as_mut().unwrap();
        match vk {
            0x0D if !ctrl && !alt => {
                self.term_find_move(i, !shift);
            }
            // Alt+C / W / R: the options, like the editor's widget
            0x43 | 0x57 | 0x52 if alt && !ctrl => {
                match vk {
                    0x43 => f.case = !f.case,
                    0x57 => f.word = !f.word,
                    _ => f.regex = !f.regex,
                }
                f.compiled = false;
                unsafe {
                    let mut m: windows_sys::Win32::UI::WindowsAndMessaging::MSG = std::mem::zeroed();
                    windows_sys::Win32::UI::WindowsAndMessaging::PeekMessageW(&mut m, self.hwnd, 0x0106, 0x0106, 1);
                }
                self.term_find_research(i);
            }
            // Ctrl+F again and Ctrl+A select the query
            0x46 | 0x41 if ctrl && !shift && !alt => {
                f.all = true;
                f.caret = f.query.chars().count();
            }
            0x56 if ctrl && !shift && !alt => {
                let text = win::get_clipboard(self.hwnd).unwrap_or_default();
                let text = text.lines().next().unwrap_or("").to_string();
                let mut changed = false;
                for c in text.chars().filter(|c| !c.is_control()) {
                    changed |= f.edit(Some(c), 0, false);
                }
                if changed {
                    self.term_find_research(i);
                }
            }
            0x43 | 0x58 if ctrl && !shift && !alt => {
                if f.all && !f.query.is_empty() {
                    let q = f.query.clone();
                    win::set_clipboard(self.hwnd, &q);
                    if vk == 0x58 && f.edit(None, 0x08, false) {
                        self.term_find_research(i);
                    }
                }
            }
            0x08 | 0x2E | 0x25 | 0x27 | 0x24 | 0x23 if !alt => {
                if f.edit(None, vk, ctrl) {
                    self.term_find_research(i);
                }
            }
            // the workbench shortcuts still work (Ctrl+P, Ctrl+`, F1 ...)
            _ if ctrl || alt || (0x70..=0x87).contains(&vk) => return false,
            _ => {}
        }
        win::drop_char(self.hwnd);
        self.invalidate();
        true
    }

    /// A char typed while the input box has the keyboard.
    pub fn term_find_char(&mut self, ch: char) {
        let Some(i) = self.term_target() else { return };
        let Some(f) = self.terms[i].find.as_mut() else { return };
        if !ch.is_control() && f.edit(Some(ch), 0, false) {
            self.term_find_research(i);
        }
        self.invalidate();
    }

    pub fn term_find_click(&mut self, what: u8) {
        let editor = what - TF_BASE >= TF_EDITOR;
        let part = (what - TF_BASE) % TF_EDITOR;
        let Some(i) = self.term_find_session(editor) else { return };
        // the widget acts on its terminal, which gets the keyboard
        self.focus = Focus::Terminal;
        self.term_editor_focus = editor;
        unsafe {
            SetFocus(self.hwnd);
        }
        let f = self.terms[i].find.as_mut().unwrap();
        match part {
            TF_INPUT => {
                f.focused = true;
                f.all = false;
                f.caret = f.query.chars().count();
            }
            TF_CASE | TF_WORD | TF_REGEX => {
                match part {
                    TF_CASE => f.case = !f.case,
                    TF_WORD => f.word = !f.word,
                    _ => f.regex = !f.regex,
                }
                f.compiled = false;
                self.term_find_research(i);
            }
            TF_PREV => self.term_find_move(i, true),
            TF_NEXT => self.term_find_move(i, false),
            TF_CLOSE => self.term_find_close(i),
            _ => {}
        }
        self.invalidate();
    }

    pub fn term_find_tooltip(&self, what: u8) -> Option<String> {
        Some(
            match (what - TF_BASE) % TF_EDITOR {
                TF_CASE => "Match Case (Alt+C)",
                TF_WORD => "Match Whole Word (Alt+W)",
                TF_REGEX => "Use Regular Expression (Alt+R)",
                TF_PREV => "Previous Match (Enter, Shift+F3)",
                TF_NEXT => "Next Match (Shift+Enter, F3)",
                TF_CLOSE => "Close (Escape)",
                _ => return None,
            }
            .into(),
        )
    }

    /// Paints the find widget of the terminal in the editor area or the panel, if it is open.
    pub fn paint_term_find(&mut self, g: &Gfx, editor: bool) {
        let Some(i) = self.term_find_session(editor) else { return };
        let area = self.term_area_of(editor);
        let w = self.s(360).min(rw(&area) - self.s(24));
        if w < self.s(200) || rh(&area) < self.s(60) {
            return;
        }
        let right = area.right - self.s(14);
        let bx = rect(right - w, area.top, right, area.top + self.s(33));
        let t = &self.t;
        let f = self.terms[i].find.as_ref().unwrap();
        let has_keys = self.focus == Focus::Terminal && self.term_editor_focus == editor && unsafe { GetFocus() } == self.hwnd;
        let base = TF_BASE + if editor { TF_EDITOR } else { 0 };
        let mut hits: Vec<(RECT, Hit)> = vec![(bx, Hit::FindBox)];
        g.fill(&rect(bx.left + self.s(2), bx.bottom, bx.right, bx.bottom + self.s(2)), blend_colorref(t.editor, 0, if t.dark { 0.6 } else { 0.15 }));
        g.fill(&bx, t.widget_bg);
        g.fill(&rect(bx.left, bx.top, bx.left + 1, bx.bottom), t.widget_border);
        g.fill(&rect(bx.right - 1, bx.top, bx.right, bx.bottom), t.widget_border);
        g.hline(bx.left, bx.right, bx.bottom - 1, t.widget_border);
        let (bw, opt_w, count_w) = (self.s(22), self.s(22), self.s(72));
        let input = rect(bx.left + self.s(6), bx.top + self.s(4), bx.right - self.s(6) - bw * 3 - count_w, bx.top + self.s(29));
        g.fill(&input, t.input_bg);
        let border = if f.error.is_some() {
            t.error
        } else if f.focused && has_keys {
            t.focus
        } else {
            t.input_border
        };
        g.frame(&input, border);
        hits.push((input, Hit::Find(base + TF_INPUT)));
        // the query, scrolled so the caret stays in view, with the caret while it has the keys
        let text_r = rect(input.left + self.s(5), input.top, input.right - self.s(4) - opt_w * 3, input.bottom);
        let before: String = f.query.chars().take(f.caret).collect();
        let cx = g.text_w(&before, self.fonts.ui);
        let shift = (cx - rw(&text_r) + self.s(2)).max(0);
        let saved = g.clip(&text_r);
        let tr = rect(text_r.left - shift, text_r.top, text_r.right + w, text_r.bottom);
        if f.query.is_empty() {
            g.text_in(&tr, "Find", self.fonts.ui, t.fg_dim, DT_LINE);
        } else {
            if f.all && f.focused && has_keys {
                let tw = g.text_w(&f.query, self.fonts.ui);
                g.fill(&rect(tr.left, input.top + self.s(5), tr.left + tw, input.bottom - self.s(5)), t.sel);
            }
            g.text_in(&tr, &f.query, self.fonts.ui, t.fg, DT_LINE);
        }
        if f.focused && has_keys && !f.all {
            let x = text_r.left - shift + cx;
            g.vline(x, input.top + self.s(5), input.bottom - self.s(5), t.fg);
        }
        g.unclip(saved);
        // the option toggles inside the box, the count and the buttons after it
        let hover = self.hover;
        let oy = input.top + (rh(&input) - self.s(20)) / 2;
        let mut ox = input.right - self.s(3) - opt_w * 3;
        for (part, label, on) in [(TF_CASE, "Aa", f.case), (TF_WORD, "ab", f.word), (TF_REGEX, ".*", f.regex)] {
            let r = xywh(ox, oy, opt_w - self.s(2), self.s(20));
            let hit = Hit::Find(base + part);
            if on {
                g.round_rect(&r, self.s(3), blend_colorref(t.input_bg, t.accent, 0.3), Some(t.accent));
            } else if hover == hit {
                g.round_rect(&r, self.s(3), t.toolbar_hover, None);
            }
            g.text_in(&r, label, self.fonts.small, if on { t.fg_strong } else { t.fg }, DT_LINE | DT_CENTER);
            if part == TF_WORD {
                let (x0, x1, y) = (r.left + self.s(5), r.right - self.s(5), r.bottom - self.s(5));
                g.hline(x0, x1, y, t.fg);
                g.vline(x0, y - self.s(2), y + 1, t.fg);
                g.vline(x1 - 1, y - self.s(2), y + 1, t.fg);
            }
            hits.push((r, hit));
            ox += opt_w;
        }
        let label = Self::term_find_count(f, self.terms[i].screen.trimmed);
        let count = rect(input.right + self.s(6), input.top, input.right + self.s(4) + count_w, input.bottom);
        g.text_in(&count, &label, self.fonts.small, if label == "No results" { t.error } else { t.fg }, DT_LINE);
        let has = !f.matches.is_empty();
        let dim = blend_colorref(t.widget_bg, t.fg, 0.4);
        let by = input.top + (rh(&input) - self.s(22)) / 2;
        let mut x = count.right;
        for (part, glyph, enabled) in [(TF_PREV, '\u{E74A}', has), (TF_NEXT, '\u{E74B}', has), (TF_CLOSE, '\u{E711}', true)] {
            let r = xywh(x, by, bw - self.s(2), self.s(22));
            let hit = Hit::Find(base + part);
            if enabled && hover == hit {
                g.round_rect(&r, self.s(3), t.toolbar_hover, None);
            }
            g.icon(&r, glyph, self.fonts.icon_small, if enabled { t.fg } else { dim });
            hits.push((r, hit));
            x += bw;
        }
        // an invalid regular expression: the reason under the box
        if let Some(e) = &f.error {
            let ew = g.text_w(e, self.fonts.small) + self.s(16);
            let er = xywh(input.left, bx.bottom + self.s(2), ew.min(rw(&area) - self.s(20)).max(rw(&input)), self.s(24));
            g.fill(&er, t.widget_bg);
            g.frame(&er, t.error);
            g.text_in(&rect(er.left + self.s(8), er.top, er.right - self.s(4), er.bottom), e, self.fonts.small, t.fg, DT_LINE);
            hits.push((er, Hit::FindBox));
        }
        self.hits.extend(hits);
    }
}
