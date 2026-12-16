//! What the app's EDIT controls (the commit box, the quick pick / input box, the find widget's
//! boxes and the Search view's boxes) do like VS Code's input boxes rather than like a plain
//! EDIT control, in a subclass installed on each of them (`install`):
//!
//! - word moves and deletes by the editor's word rules (VS Code's word separators):
//!   Ctrl+Left / Ctrl+Right (with Shift: extend the selection), Ctrl+Backspace / Ctrl+Delete,
//!   and the word a double-click selects. A plain EDIT control stops only at spaces, types a box
//!   char on Ctrl+Backspace and deletes to the end of the line on Ctrl+Delete;
//! - undo / redo of every edit (Ctrl+Z, Ctrl+Y, Ctrl+Shift+Z), typing grouped by words. A plain
//!   EDIT control keeps one step, which Ctrl+Z toggles, and has no redo;
//! - multi-line text in the find, replace and Search boxes (`allow_newlines`), like VS Code's
//!   find input: a line break shows as `NEWLINE`, pasting keeps every line (a one-line EDIT
//!   control keeps only the first), copying gives the line breaks back, and Ctrl+Enter
//!   (`insert_newline`) starts a new line.

use std::cell::RefCell;
use std::collections::HashMap;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, GetKeyboardState, SetKeyboardState, VK_CONTROL, VK_LCONTROL, VK_LMENU, VK_MENU, VK_RCONTROL, VK_RMENU, VK_SHIFT};
use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::editor::{self, Pos};

const EM_GETSEL: u32 = 0x00B0;
const EM_SETSEL: u32 = 0x00B1;
const EM_SCROLLCARET: u32 = 0x00B7;
const EM_REPLACESEL: u32 = 0x00C2;
const EM_UNDO: u32 = 0x00C7;
const EM_POSFROMCHAR: u32 = 0x00D6;
const EM_CHARFROMPOS: u32 = 0x00D7;

/// The char a line break of a multi-line query shows as in a one-line box.
pub const NEWLINE: char = '\u{21B5}';

/// Text with line breaks as a box with `allow_newlines` shows it.
fn shown(s: &str) -> String {
    s.replace("\r\n", "\n").replace('\r', "\n").replace('\n', &NEWLINE.to_string())
}

/// The text of a box with `allow_newlines`, with its line breaks.
pub fn query_text(hwnd: HWND) -> String {
    crate::win::get_text(hwnd).replace(NEWLINE, "\n")
}

/// Sets the text of a box with `allow_newlines`.
pub fn set_query_text(hwnd: HWND, s: &str) {
    crate::win::set_text(hwnd, &shown(s));
}

/// Ctrl+Enter in a box with `allow_newlines`: a line break at the caret.
pub fn insert_newline(hwnd: HWND) {
    let z: Vec<u16> = NEWLINE.to_string().encode_utf16().chain([0]).collect();
    unsafe {
        SendMessageW(hwnd, EM_REPLACESEL, 1, z.as_ptr() as LPARAM);
    }
}

/// Id of the subclass (the boxes' own subclasses use 1 to 8).
const SUBCLASS_ID: usize = 0x7E57;
/// Undo steps kept per box.
const MAX_UNDO: usize = 200;

/// A word key of a text box.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WordKey {
    /// Ctrl+Left.
    Left,
    /// Ctrl+Right.
    Right,
    /// Ctrl+Backspace.
    DeleteLeft,
    /// Ctrl+Delete.
    DeleteRight,
}

/// The text of a box in lines (split at "\r\n" or "\n"), each with the UTF-16 offset it starts
/// at: EDIT controls count in UTF-16 units, the editor's word functions in chars of lines.
struct Lines {
    lines: Vec<String>,
    starts: Vec<usize>,
}

impl Lines {
    fn new(text: &[u16]) -> Lines {
        let (mut lines, mut starts) = (Vec::new(), vec![0]);
        let mut s = 0;
        for (i, &u) in text.iter().enumerate() {
            if u == u16::from(b'\n') {
                let e = if i > s && text[i - 1] == u16::from(b'\r') { i - 1 } else { i };
                lines.push(String::from_utf16_lossy(&text[s..e]));
                s = i + 1;
                starts.push(s);
            }
        }
        lines.push(String::from_utf16_lossy(&text[s..]));
        Lines { lines, starts }
    }

    /// The (line, char column) of UTF-16 offset `i` (inside a line break: the line's end).
    fn pos(&self, i: usize) -> Pos {
        let l = self.starts.partition_point(|&s| s <= i).saturating_sub(1);
        let mut at = self.starts[l];
        let mut col = 0;
        for ch in self.lines[l].chars() {
            if at >= i {
                break;
            }
            at += ch.len_utf16();
            col += 1;
        }
        (l, col)
    }

    /// The UTF-16 offset of (line, char column) `p`.
    fn index(&self, p: Pos) -> usize {
        self.starts[p.0] + self.lines[p.0].chars().take(p.1).map(char::len_utf16).sum::<usize>()
    }
}

/// Where word key `key` takes the caret at UTF-16 offset `caret` of `text`: the new caret for
/// a move, the other end of the text to delete for a delete (`caret` itself when there is
/// nothing to delete).
pub fn word_target(text: &[u16], caret: usize, key: WordKey) -> usize {
    let t = Lines::new(text);
    let p = t.pos(caret.min(text.len()));
    let q = match key {
        WordKey::Left => editor::word_left(&t.lines, p),
        WordKey::Right => editor::word_right(&t.lines, p),
        WordKey::DeleteLeft => editor::word_delete_left(&t.lines, p).unwrap_or(p),
        WordKey::DeleteRight => editor::word_delete_right(&t.lines, p).unwrap_or(p),
    };
    t.index(q)
}

/// The word (or run of spaces / punctuation) of `text` holding the char at UTF-16 offset `at`,
/// as UTF-16 offsets: what a double-click selects. An empty line gives an empty range.
pub fn word_range(text: &[u16], at: usize) -> (usize, usize) {
    let t = Lines::new(text);
    let p = t.pos(at.min(text.len()));
    let (s, e) = editor::word_at(&t.lines[p.0], p.1);
    (t.index((p.0, s)), t.index((p.0, e)))
}

fn text_of(hwnd: HWND) -> Vec<u16> {
    unsafe {
        let n = GetWindowTextLengthW(hwnd);
        let mut buf = vec![0u16; n as usize + 1];
        let got = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        buf.truncate(got.max(0) as usize);
        buf
    }
}

/// The selection of a box as (start, end), in order.
unsafe fn selection(hwnd: HWND) -> (usize, usize) {
    let (mut s, mut e) = (0u32, 0u32);
    SendMessageW(hwnd, EM_GETSEL, &mut s as *mut u32 as usize, &mut e as *mut u32 as LPARAM);
    (s as usize, e as usize)
}

/// The end of the selection (`s`, `e`) the caret is at (EM_GETSEL gives the selection in order
/// whichever way it was made): the one nearest to the caret's char.
unsafe fn caret_of(hwnd: HWND, s: usize, e: usize) -> usize {
    if s == e {
        return s;
    }
    let mut pt = POINT { x: 0, y: 0 };
    if GetCaretPos(&mut pt) == 0 {
        return e;
    }
    // EM_CHARFROMPOS gives 16 bits of the index: compare the low 16 bits of the ends
    let lp = ((pt.y as u32 & 0xFFFF) << 16 | (pt.x as u32 & 0xFFFF)) as LPARAM;
    let at = (SendMessageW(hwnd, EM_CHARFROMPOS, 0, lp) & 0xFFFF) as usize;
    let d = |i: usize| (at as isize - (i & 0xFFFF) as isize).unsigned_abs();
    if d(s) < d(e) {
        s
    } else {
        e
    }
}

/// The EDIT class's own window procedure, under every subclass.
unsafe fn edit_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let p = GetClassLongPtrW(hwnd, GCLP_WNDPROC);
    // SAFETY: the class procedure of a window is a WNDPROC
    let f: WNDPROC = std::mem::transmute::<usize, WNDPROC>(p);
    CallWindowProcW(f, hwnd, msg, wp, lp)
}

/// Moves the caret of the selection (`s`, `e`, caret at `caret`) to `to` keeping its other end,
/// with the box's own Shift+Left / Shift+Right: a single-line EDIT control puts the caret at the
/// end of any selection EM_SETSEL makes, so a selection made leftwards can't be set directly.
unsafe fn extend_to(hwnd: HWND, s: usize, e: usize, caret: usize, to: usize) {
    let anchor = if caret == s { e } else { s };
    let mut keys = [0u8; 256];
    GetKeyboardState(keys.as_mut_ptr());
    let held = keys;
    for vk in [VK_CONTROL, VK_LCONTROL, VK_RCONTROL, VK_MENU, VK_LMENU, VK_RMENU] {
        keys[vk as usize] &= !0x80;
    }
    keys[VK_SHIFT as usize] |= 0x80;
    SetKeyboardState(keys.as_ptr());
    let vk = if to < caret { 0x25 } else { 0x27 };
    let mut c = caret;
    while c != to {
        edit_proc(hwnd, WM_KEYDOWN, vk, 1);
        let (s, e) = selection(hwnd);
        let n = if s == anchor { e } else { s };
        // at the start / end of the text, or past `to` (a char cluster the box moves over whole)
        if n == c || (vk == 0x25 && n <= to) || (vk == 0x27 && n >= to) {
            break;
        }
        c = n;
    }
    SetKeyboardState(held.as_ptr());
}

/// Handles a word key pressed in box `hwnd` (Ctrl+Left / Right with or without Shift,
/// Ctrl+Backspace, Ctrl+Delete); true when it was one.
pub fn word_key(hwnd: HWND, vk: u16, ctrl: bool, shift: bool, alt: bool) -> bool {
    if !ctrl || alt {
        return false;
    }
    let key = match vk {
        0x25 => WordKey::Left,
        0x27 => WordKey::Right,
        0x08 if !shift => WordKey::DeleteLeft,
        0x2E if !shift => WordKey::DeleteRight,
        _ => return false,
    };
    unsafe {
        let (s, e) = selection(hwnd);
        let caret = caret_of(hwnd, s, e);
        match key {
            WordKey::Left | WordKey::Right => {
                let to = word_target(&text_of(hwnd), caret, key);
                if shift {
                    extend_to(hwnd, s, e, caret, to);
                } else {
                    SendMessageW(hwnd, EM_SETSEL, to, to as LPARAM);
                }
                SendMessageW(hwnd, EM_SCROLLCARET, 0, 0);
            }
            _ => {
                if GetWindowLongW(hwnd, GWL_STYLE) & ES_READONLY != 0 {
                    return true;
                }
                // a selection goes alone, like Backspace / Delete
                let (a, b) = if s != e {
                    (s, e)
                } else {
                    let to = word_target(&text_of(hwnd), caret, key);
                    (to.min(caret), to.max(caret))
                };
                if a != b {
                    // undo brings back the caret, not the range selected to delete it
                    with_hist(hwnd, |h| h.sel_hint = Some((s, e)));
                    SendMessageW(hwnd, EM_SETSEL, a, b as LPARAM);
                    let empty = [0u16];
                    // the box reports the change (EN_CHANGE) and the subclass records it
                    SendMessageW(hwnd, EM_REPLACESEL, 1, empty.as_ptr() as LPARAM);
                }
            }
        }
    }
    true
}

/// A double-click in box `hwnd` at client point `lp` (after the box handled it): selects the
/// word under the pointer by the editor's word rules, without the spaces after it.
fn double_click(hwnd: HWND, lp: LPARAM) {
    unsafe {
        let text = text_of(hwnd);
        // EM_CHARFROMPOS gives 16 bits of the index: past 64K chars keep the box's own word
        if text.is_empty() || text.len() > 0xFFFF {
            return;
        }
        let x = (lp & 0xFFFF) as i16 as i32;
        let near = (SendMessageW(hwnd, EM_CHARFROMPOS, 0, lp) & 0xFFFF) as usize;
        // the char under the pointer: the one before the nearest boundary when the pointer is
        // left of it (the right half of a char), or at the end of the text
        let bx = if near < text.len() { (SendMessageW(hwnd, EM_POSFROMCHAR, near, 0) & 0xFFFF) as i16 as i32 } else { i32::MAX };
        let at = if near > 0 && (near >= text.len() || x < bx) && !matches!(text[near - 1], 0x0A | 0x0D) { near - 1 } else { near };
        let (s, e) = word_range(&text, at);
        if s != e {
            SendMessageW(hwnd, EM_SETSEL, s, e as LPARAM);
        }
    }
}

// ------------------------------------------------------------------ undo / redo

/// A state of a box: its text and selection.
#[derive(Clone)]
struct State {
    text: Vec<u16>,
    sel: (usize, usize),
}

/// How an edit joins the undo step before it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// A char typed: typing joins one step until a space starts a new word.
    Type,
    /// Backspace / Delete of one char: a run of them is one step.
    Erase,
    /// Anything else (paste, cut, a word delete, text set by the app) is a step of its own.
    Other,
}

#[derive(Default)]
struct History {
    undo: Vec<State>,
    redo: Vec<State>,
    /// The kind and resulting text of the last edit, to join the next one to it.
    last: Option<(Kind, Vec<u16>)>,
    /// Depth of the messages being recorded (an edit's nested messages are part of it).
    depth: u32,
    /// An undo / redo is setting the text.
    restoring: bool,
    /// Text the app sets (WM_SETTEXT) starts the history over instead of being a step.
    reset_on_set: bool,
    /// The history started over, or an undo / redo ran, during the message being recorded.
    reset: bool,
    /// The selection the next recorded edit's undo step brings back, instead of the one the
    /// edit starts with (a word delete selects what it deletes).
    sel_hint: Option<(usize, usize)>,
    /// The box takes multi-line text (`allow_newlines`).
    newlines: bool,
}

thread_local! {
    static HIST: RefCell<HashMap<usize, History>> = RefCell::new(HashMap::new());
}

fn with_hist<R>(hwnd: HWND, f: impl FnOnce(&mut History) -> R) -> Option<R> {
    HIST.with(|h| h.borrow_mut().get_mut(&(hwnd as usize)).map(f))
}

/// Adds the subclass to box `hwnd` (after its own subclass, so it sees the messages first).
/// `reset_on_set`: text set by the app starts its undo history over (the quick pick, which each
/// picker reuses), instead of being an undo step (the commit, find and search boxes).
pub fn install(hwnd: HWND, reset_on_set: bool) {
    HIST.with(|h| h.borrow_mut().insert(hwnd as usize, History { reset_on_set, ..Default::default() }));
    unsafe {
        SetWindowSubclass(hwnd, Some(textbox_proc), SUBCLASS_ID, 0);
    }
}

/// Lets box `hwnd` (after `install`) take multi-line text: see the module's comment.
pub fn allow_newlines(hwnd: HWND) {
    with_hist(hwnd, |h| h.newlines = true);
}

/// Paste / copy / cut of a box with `allow_newlines`: line breaks come in as `NEWLINE` and go
/// out as line breaks. None for text without them (the box's own handling).
unsafe fn newline_clipboard(hwnd: HWND, msg: u32) -> Option<LRESULT> {
    if !with_hist(hwnd, |h| h.newlines).unwrap_or(false) {
        return None;
    }
    if msg == WM_PASTE {
        let text = crate::win::get_clipboard(hwnd).filter(|t| t.contains(['\r', '\n']))?;
        let z: Vec<u16> = shown(&text).encode_utf16().chain([0]).collect();
        SendMessageW(hwnd, EM_REPLACESEL, 1, z.as_ptr() as LPARAM);
        return Some(0);
    }
    let (s, e) = selection(hwnd);
    let text = String::from_utf16_lossy(text_of(hwnd).get(s..e)?);
    if !text.contains(NEWLINE) {
        return None;
    }
    if !crate::win::try_set_clipboard(hwnd, &text.replace(NEWLINE, "\r\n")) {
        return Some(0);
    }
    if msg == WM_CUT {
        let z = [0u16];
        SendMessageW(hwnd, EM_REPLACESEL, 1, z.as_ptr() as LPARAM);
    }
    Some(0)
}

/// Undo (`redo` false) or redo the last step of box `hwnd`.
unsafe fn undo(hwnd: HWND, redo: bool) {
    let now = State { text: text_of(hwnd), sel: selection(hwnd) };
    let Some(Some(to)) = with_hist(hwnd, |h| {
        let to = if redo { h.redo.pop() } else { h.undo.pop() }?;
        if redo { &mut h.undo } else { &mut h.redo }.push(now);
        h.last = None;
        h.restoring = true;
        // not an edit of the message being recorded (the context menu's Undo)
        h.reset = true;
        Some(to)
    }) else {
        return;
    };
    let mut z = to.text.clone();
    z.push(0);
    // the box reports the change (EN_CHANGE) as for any edit
    SetWindowTextW(hwnd, z.as_ptr());
    SendMessageW(hwnd, EM_SETSEL, to.sel.0, to.sel.1 as LPARAM);
    SendMessageW(hwnd, EM_SCROLLCARET, 0, 0);
    with_hist(hwnd, |h| h.restoring = false);
}

/// The kind of edit a message may make; None for messages that don't edit.
fn edit_kind(msg: u32, wp: WPARAM) -> Option<Kind> {
    match msg {
        WM_CHAR if wp == 0x08 => Some(Kind::Erase),
        WM_CHAR if wp >= 0x20 && wp != 0x7F => Some(Kind::Type),
        // an IME's composition shows in the box as it changes: one step with the typing
        WM_IME_CHAR | WM_IME_COMPOSITION | WM_IME_ENDCOMPOSITION => Some(Kind::Type),
        WM_KEYDOWN if wp == 0x2E && unsafe { GetKeyState(VK_SHIFT as i32) } >= 0 && unsafe { GetKeyState(VK_CONTROL as i32) } >= 0 => Some(Kind::Erase),
        WM_CHAR | WM_KEYDOWN | WM_PASTE | WM_CUT | WM_CLEAR | EM_REPLACESEL | WM_SETTEXT | WM_CONTEXTMENU => Some(Kind::Other),
        _ => None,
    }
}

/// Runs message `msg` through the box, recording the edit it makes as an undo step.
unsafe fn record(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM, kind: Kind) -> LRESULT {
    let set_by_app = msg == WM_SETTEXT;
    let skip = with_hist(hwnd, |h| {
        let outer = h.depth == 0 && !h.restoring;
        if outer {
            h.reset = false;
        }
        h.depth += 1;
        // text the app sets: a new history for the quick pick
        if set_by_app && h.reset_on_set && !h.restoring {
            *h = History { reset_on_set: true, depth: h.depth, reset: true, ..Default::default() };
        }
        !outer
    })
    .unwrap_or(true);
    let hint = if skip { None } else { with_hist(hwnd, |h| h.sel_hint.take()).flatten() };
    let before = if skip { None } else { Some(State { text: text_of(hwnd), sel: hint.unwrap_or_else(|| selection(hwnd)) }) };
    let r = DefSubclassProc(hwnd, msg, wp, lp);
    with_hist(hwnd, |h| h.depth = h.depth.saturating_sub(1));
    let Some(before) = before else { return r };
    let after = text_of(hwnd);
    if after == before.text {
        return r;
    }
    // a space typed after a word: a new step, like VS Code's typing
    let ws = |c: u16| c == 0x20 || c == 0x09;
    let word_start = msg == WM_CHAR && kind == Kind::Type && ws(wp as u16) && before.sel.0 > 0 && !before.text.get(before.sel.0 - 1).is_some_and(|&c| ws(c));
    with_hist(hwnd, |h| {
        if h.reset {
            h.last = Some((Kind::Other, after));
            return;
        }
        let joins = kind != Kind::Other && !word_start && h.last.as_ref().is_some_and(|(k, t)| *k == kind && *t == before.text);
        if !joins {
            h.undo.push(before);
            if h.undo.len() > MAX_UNDO {
                h.undo.remove(0);
            }
        }
        h.redo.clear();
        h.last = Some((kind, after));
    });
    r
}

/// The subclass of the boxes: word keys, double-click words, and undo / redo.
unsafe extern "system" fn textbox_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _id: usize, _data: usize) -> LRESULT {
    match msg {
        WM_KEYDOWN => {
            let down = |vk: u16| GetKeyState(vk as i32) < 0;
            let (ctrl, shift, alt) = (down(VK_CONTROL), down(VK_SHIFT), down(VK_MENU));
            let vk = wp as u16;
            if ctrl && !alt && (vk == 0x5A || (vk == 0x59 && !shift)) {
                // Ctrl+Z: undo; Ctrl+Y / Ctrl+Shift+Z: redo
                undo(hwnd, vk == 0x59 || shift);
                crate::win::drop_char(hwnd);
                return 0;
            }
            if word_key(hwnd, vk, ctrl, shift, alt) {
                // Ctrl+Backspace's char (0x7F) would type a box char
                crate::win::drop_char(hwnd);
                return 0;
            }
        }
        // the box's own undo (Ctrl+Z's char, the context menu's Undo) is the history's
        WM_CHAR if wp == 0x1A || wp == 0x19 => return 0,
        WM_UNDO | EM_UNDO => {
            undo(hwnd, false);
            return 1;
        }
        WM_LBUTTONDBLCLK => {
            let r = DefSubclassProc(hwnd, msg, wp, lp);
            double_click(hwnd, lp);
            return r;
        }
        WM_PASTE | WM_COPY | WM_CUT => {
            if let Some(r) = newline_clipboard(hwnd, msg) {
                return r;
            }
        }
        WM_NCDESTROY => {
            HIST.with(|h| h.borrow_mut().remove(&(hwnd as usize)));
            RemoveWindowSubclass(hwnd, Some(textbox_proc), SUBCLASS_ID);
            return DefSubclassProc(hwnd, msg, wp, lp);
        }
        _ => {}
    }
    match edit_kind(msg, wp) {
        Some(kind) => record(hwnd, msg, wp, lp, kind),
        None => DefSubclassProc(hwnd, msg, wp, lp),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    fn stops(text: &str, from: usize, key: WordKey) -> Vec<usize> {
        let t = u(text);
        let mut out = Vec::new();
        let mut p = from;
        loop {
            let q = word_target(&t, p, key);
            if q == p {
                return out;
            }
            out.push(q);
            p = q;
        }
    }

    #[test]
    fn word_moves_follow_the_editor() {
        assert_eq!(stops("foo.bar  baz", 0, WordKey::Right), [3, 7, 12]);
        assert_eq!(stops("foo.bar  baz", 12, WordKey::Left), [9, 4, 0]);
        assert_eq!(stops("src/app.rs --flag", 0, WordKey::Right), [3, 7, 10, 13, 17]);
        // across "\r\n": to the first / last word of the next / previous line
        assert_eq!(stops("ab\r\n  cd", 0, WordKey::Right), [2, 8]);
        assert_eq!(stops("ab\r\n  cd", 8, WordKey::Left), [6, 4, 0]);
        // UTF-16 offsets: a char outside the BMP is two units
        assert_eq!(stops("😀ab cd", 0, WordKey::Right), [4, 7]);
    }

    #[test]
    fn word_deletes_follow_the_editor() {
        let t = u("git commit  -m");
        assert_eq!(word_target(&t, 14, WordKey::DeleteLeft), 13);
        assert_eq!(word_target(&t, 12, WordKey::DeleteLeft), 10);
        assert_eq!(word_target(&t, 10, WordKey::DeleteLeft), 4);
        assert_eq!(word_target(&t, 0, WordKey::DeleteLeft), 0);
        assert_eq!(word_target(&t, 3, WordKey::DeleteRight), 4);
        assert_eq!(word_target(&t, 4, WordKey::DeleteRight), 10);
        assert_eq!(word_target(&t, 14, WordKey::DeleteRight), 14);
        // a line break goes with Ctrl+Backspace at a line's start
        let t = u("ab\r\ncd");
        assert_eq!(word_target(&t, 4, WordKey::DeleteLeft), 2);
        assert_eq!(word_target(&t, 2, WordKey::DeleteRight), 4);
    }

    #[test]
    fn query_line_breaks_show_as_a_char() {
        assert_eq!(shown("a\r\nb\nc\rd"), "a\u{21B5}b\u{21B5}c\u{21B5}d");
        assert_eq!(shown("plain"), "plain");
    }

    #[test]
    fn double_click_words() {
        let t = u("a.b  foo_1\r\nx");
        assert_eq!(word_range(&t, 0), (0, 1));
        assert_eq!(word_range(&t, 1), (1, 2));
        assert_eq!(word_range(&t, 3), (3, 5));
        assert_eq!(word_range(&t, 7), (5, 10));
        assert_eq!(word_range(&t, 12), (12, 13));
    }
}

