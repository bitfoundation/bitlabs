//! Text editing for files opened from the Explorer: caret, selection, undo / redo,
//! clipboard and saving. A file keeps its encoding (UTF-8 with or without BOM, UTF-16
//! LE / BE) and its line endings (CRLF or LF) when saved.

use std::path::Path;

use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetDoubleClickTime, GetFocus};
use windows_sys::Win32::UI::WindowsAndMessaging::GetMessageTime;

use crate::app::*;
use crate::theme::blend_colorref;
use crate::app::Cmd;
use crate::ui::Menu;
use crate::win::{self, rect, rh, rw, Gfx, MenuItem, DT_LINE};

use windows_sys::Win32::Graphics::Gdi::DT_RIGHT;

/// (line, column) where the column counts chars (not bytes) of the line.
pub type Pos = (usize, usize);

/// Tab stops in the editor, like the viewer's tab expansion.
pub const TAB: usize = 4;
/// Undo steps kept per file.
const MAX_UNDO: usize = 5000;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Enc {
    #[default]
    Utf8,
    Utf8Bom,
    Utf16Le,
    Utf16Be,
}

impl Enc {
    pub fn label(self) -> &'static str {
        match self {
            Enc::Utf8 => "UTF-8",
            Enc::Utf8Bom => "UTF-8 with BOM",
            Enc::Utf16Le => "UTF-16 LE",
            Enc::Utf16Be => "UTF-16 BE",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum EditKind {
    Other,
    Type,
    Back,
    Del,
}

/// One undo step: `old` at `at` was replaced with `new`.
#[derive(Clone, Debug)]
struct Edit {
    at: Pos,
    old: String,
    new: String,
    /// (cursor, anchor) before the edit.
    before: (Pos, Pos),
    kind: EditKind,
    /// The step switches the line ending used when saving (Change End of Line Sequence)
    /// instead of changing text.
    eol: bool,
}

/// Identifies a file view's text for as long as the view lives (the find widget's matches
/// belong to one); every view, editable or not, gets a new one.
#[derive(Debug)]
pub struct Uid(pub u64);

impl Default for Uid {
    fn default() -> Uid {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        Uid(NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
    }
}

/// Editing state of a text file view. `editable` is false for conflict views, files
/// opened from a change, and files that would not survive a save (invalid UTF-8 / UTF-16).
#[derive(Default)]
pub struct EditState {
    pub editable: bool,
    pub enc: Enc,
    pub crlf: bool,
    /// Indentation unit inserted by Tab: "\t" or spaces.
    pub indent: String,
    pub cur: Pos,
    /// Selection anchor; equal to `cur` when nothing is selected.
    pub anchor: Pos,
    /// Visual column kept while moving up / down.
    pub want_vcol: Option<usize>,
    undo: Vec<Edit>,
    redo: Vec<Edit>,
    /// Undo depth that matches the file on disk (None: no state matches).
    saved_at: Option<usize>,
    /// The next edit starts a new undo step instead of extending the last one.
    pub(crate) seal: bool,
    /// High surrogate of a character typed as two WM_CHAR messages.
    pub surrogate: u16,
    /// (message time, line) of the last double click: a third click on that line soon after
    /// selects the line.
    dbl_at: Option<(u32, usize)>,
    pub uid: Uid,
    /// Changes with every edit, undo and redo.
    pub version: u64,
    /// The find widget's Find in Selection range in this text: every edit, undo and redo moves
    /// it along, so it keeps covering the same text however the text changes.
    pub find_scope: Option<(Pos, Pos)>,
    /// Visual rows of the long lines with word wrap.
    pub segs: crate::wrap::SegCache,
    /// Cursor Undo (Ctrl+U): the earlier (cursor, anchor) of caret moves that were not edits,
    /// and the last one seen with its text version.
    pub(crate) cursor_hist: Vec<(Pos, Pos)>,
    pub(crate) cursor_seen: Option<(Pos, Pos, u64)>,
}

impl EditState {
    pub fn new(lines: &[String], enc: Enc, crlf: bool, editable: bool) -> EditState {
        EditState { editable, enc, crlf, indent: detect_indent(lines), saved_at: Some(0), seal: true, ..Default::default() }
    }

    pub fn dirty(&self) -> bool {
        self.editable && self.saved_at != Some(self.undo.len())
    }
}

// ------------------------------------------------------------------ text helpers

pub fn char_len(s: &str) -> usize {
    s.chars().count()
}

/// Byte offset of char column `col` (the end of the string past the last char).
pub fn bidx(s: &str, col: usize) -> usize {
    s.char_indices().nth(col).map(|(i, _)| i).unwrap_or(s.len())
}

/// Visual column of char column `col` (tabs expanded).
pub fn vcol(s: &str, col: usize) -> usize {
    let mut v = 0;
    for ch in s.chars().take(col) {
        v += if ch == '\t' { TAB - v % TAB } else { 1 };
    }
    v
}

/// Char column closest to visual column `target` (rounding to the nearer edge).
pub fn col_at_vcol(s: &str, target2: usize) -> usize {
    col_at_vcol_from(s, (0, 0, 0), target2)
}

/// A known point of a line: (char column, visual column, byte offset), like a wrapped row's
/// start. Walks along a line start there instead of at the line's start.
pub type At = (usize, usize, usize);

/// `col_at_vcol` starting from `at` (at or before the target).
pub fn col_at_vcol_from(s: &str, at: At, target2: usize) -> usize {
    // target2 is in half columns so a click on a char's right half lands after it
    let (mut i, mut v, b) = at;
    for ch in s[b..].chars() {
        let w = if ch == '\t' { TAB - v % TAB } else { 1 };
        if target2 < v * 2 + w {
            return i;
        }
        v += w;
        i += 1;
    }
    i
}

/// The cells (tabs expanded, one char per cell) of visual columns `from..to` of `s`, walking
/// from `at` (at or before `from`), and the point where the first of them starts: at or left
/// of `from`, when a tab crosses it. The chars before are counted, not stored, so painting the
/// end of a huge one-line file allocates only what is in view.
pub fn display_range(s: &str, at: At, from: usize, to: usize) -> (Vec<char>, At) {
    let mut out = Vec::new();
    let (mut i, mut v, b0) = at;
    let mut start = None;
    for (b, ch) in s[b0..].char_indices() {
        if v >= to {
            start.get_or_insert((i, v, b0 + b));
            break;
        }
        let w = if ch == '\t' { TAB - v % TAB } else { 1 };
        if v + w > from {
            if start.is_none() {
                start = Some((i, v, b0 + b));
                out.reserve(to - from);
            }
            // the part of a tab left of `from` is not a cell of the range
            let skip = from.saturating_sub(v);
            if ch == '\t' {
                out.extend(std::iter::repeat_n(' ', w - skip));
            } else {
                out.push(ch);
            }
        }
        v += w;
        i += 1;
    }
    (out, start.unwrap_or((i, v, s.len())))
}

/// Line text with tabs expanded, one char per cell, up to `max` cells (or a bit past it
/// after a tab): painting needs the visible part only, not all of a huge one-line file.
pub fn display_chars(s: &str, max: usize) -> Vec<char> {
    let mut out = Vec::with_capacity(s.len().min(max));
    for ch in s.chars() {
        if out.len() >= max {
            break;
        }
        if ch == '\t' {
            let n = TAB - out.len() % TAB;
            out.extend(std::iter::repeat(' ').take(n));
        } else {
            out.push(ch);
        }
    }
    out
}

fn detect_indent(lines: &[String]) -> String {
    let (mut tabs, mut spaces, mut two) = (0, 0, 0);
    for l in lines.iter().take(2000) {
        if l.starts_with('\t') {
            tabs += 1;
        } else if l.starts_with("  ") {
            let n = l.len() - l.trim_start_matches(' ').len();
            if n % 2 == 0 {
                spaces += 1;
                if n % 4 == 2 {
                    two += 1;
                }
            }
        }
    }
    if tabs > spaces {
        "\t".into()
    } else if spaces > 0 && two * 4 > spaces {
        "  ".into()
    } else {
        "    ".into()
    }
}

/// The indentation `indent` becomes with Tab (`outdent`: Shift+Tab) on selected lines, like VS
/// Code's tab stops: the text moves to the next (previous) multiple of the indentation width,
/// and the indentation is rebuilt in the file's unit (tabs, or `spaces` spaces), whatever mix of
/// tabs and spaces it had.
fn shift_indent(indent: &str, outdent: bool, tabs: bool, spaces: usize) -> String {
    let width = if tabs { TAB } else { spaces.max(1) };
    let v = vcol(indent, char_len(indent));
    let stop = if outdent { v.saturating_sub(1) / width * width } else { (v / width + 1) * width };
    if tabs {
        "\t".repeat(stop / TAB)
    } else {
        " ".repeat(stop)
    }
}

/// VS Code's default `editor.wordSeparators`: with spaces and tabs, the chars that end a word.
/// Every other char is part of words (`€foo` is one word).
pub const WORD_SEPARATORS: &str = "`~!@#$%^&*()-=+[{]}\\|;:'\",.<>/?";

/// Class of a char for words (VS Code's WordCharacterClassifier): 0 whitespace (and line
/// breaks), 1 separator, 2 word char.
pub fn class(ch: char) -> u8 {
    if matches!(ch, ' ' | '\t' | '\n' | '\r') {
        0
    } else if ch.is_ascii() && WORD_SEPARATORS.contains(ch) {
        1
    } else {
        2
    }
}

/// A word of VS Code's word operations: a run of word chars or of separators.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Word {
    start: usize,
    end: usize,
    /// 1 separators, 2 word chars.
    kind: u8,
    /// Class of the char on the far side of the word from where the search started.
    next: u8,
}

impl Word {
    /// A single separator before a word char (the '.' of `a.b`): word moves skip it.
    fn lone_separator(&self) -> bool {
        self.kind == 1 && self.end - self.start == 1 && self.next == 2
    }
}

/// End of the run of class `kind` starting at char column `col` (byte `b`) of `line`.
fn run_end(line: &str, kind: u8, col: usize, b: usize) -> usize {
    col + line[b..].chars().take_while(|c| class(*c) == kind).count()
}

/// Start of the run of class `kind` ending at char column `col` (byte `b`) of `line`.
fn run_start(line: &str, kind: u8, col: usize, b: usize) -> usize {
    col - line[..b].chars().rev().take_while(|c| class(*c) == kind).count()
}

/// The word before char column `col` (VS Code's _findPreviousWordOnLine).
fn prev_word(line: &str, col: usize) -> Option<Word> {
    let b = bidx(line, col);
    let mut kind = 0;
    let mut i = col;
    for (at, ch) in line[..b].char_indices().rev() {
        i -= 1;
        let c = class(ch);
        if (c == 0 && kind != 0) || (c != 0 && kind != 0 && c != kind) {
            let after = at + ch.len_utf8();
            return Some(Word { start: i + 1, end: run_end(line, kind, i + 1, after), kind, next: c });
        }
        if c != 0 {
            kind = c;
        }
    }
    (kind != 0).then(|| Word { start: 0, end: run_end(line, kind, 0, 0), kind, next: 0 })
}

/// The word at or after char column `col` (VS Code's _findNextWordOnLine).
fn next_word(line: &str, col: usize) -> Option<Word> {
    let b = bidx(line, col);
    let mut kind = 0;
    let mut i = col;
    for (at, ch) in line[b..].char_indices() {
        let c = class(ch);
        if (c == 0 && kind != 0) || (c != 0 && kind != 0 && c != kind) {
            return Some(Word { start: run_start(line, kind, i, b + at), end: i, kind, next: c });
        }
        if c != 0 {
            kind = c;
        }
        i += 1;
    }
    (kind != 0).then(|| Word { start: run_start(line, kind, i, line.len()), end: i, kind, next: 0 })
}

/// Ctrl+Left (VS Code's cursorWordLeft) in `lines`: the start of the word before `p`, skipping
/// a single separator between words (`a.b.c|` goes to `c`, `b`, `a`); from a line's start, the
/// last word of the line above.
pub fn word_left<S: AsRef<str>>(lines: &[S], p: Pos) -> Pos {
    let (l, c) = if p.1 == 0 && p.0 > 0 { (p.0 - 1, char_len(lines[p.0 - 1].as_ref())) } else { p };
    let line = lines[l].as_ref();
    let mut w = prev_word(line, c);
    if let Some(x) = w.filter(|x| x.lone_separator()) {
        w = prev_word(line, x.start);
    }
    (l, w.map_or(0, |w| w.start))
}

/// Ctrl+Right (VS Code's cursorWordEndRight) in `lines`: the end of the word after `p`,
/// skipping a single separator between words; from a line's end, the first word of the line
/// below.
pub fn word_right<S: AsRef<str>>(lines: &[S], p: Pos) -> Pos {
    let (l, c) = if p.1 >= char_len(lines[p.0].as_ref()) && p.0 + 1 < lines.len() { (p.0 + 1, 0) } else { p };
    let line = lines[l].as_ref();
    let mut w = next_word(line, c);
    if let Some(x) = w.filter(|x| x.lone_separator()) {
        w = next_word(line, x.end);
    }
    (l, w.map_or(char_len(line), |w| w.end))
}

/// Where Ctrl+Backspace (VS Code's deleteWordLeft) deletes from, back from `cur` in `lines`;
/// None at the start of the text.
pub fn word_delete_left<S: AsRef<str>>(lines: &[S], cur: Pos) -> Option<Pos> {
    // like VS Code, two or more spaces / tabs before the caret go alone (not with the word
    // before them)
    let line = lines[cur.0].as_ref();
    let ws = line[..bidx(line, cur.1)].chars().rev().take_while(|c| *c == ' ' || *c == '\t').count();
    if ws >= 2 {
        Some((cur.0, cur.1 - ws))
    } else if cur.1 > 0 {
        // to the start of the word before (a separator alone is a word here, unlike Ctrl+Left)
        Some((cur.0, prev_word(line, cur.1).map_or(0, |w| w.start)))
    } else if cur.0 > 0 {
        Some((cur.0 - 1, char_len(lines[cur.0 - 1].as_ref())))
    } else {
        None
    }
}

/// Where Ctrl+Delete (VS Code's deleteWordRight) deletes to, on from `cur` in `lines`; None at
/// the end of the text.
pub fn word_delete_right<S: AsRef<str>>(lines: &[S], cur: Pos) -> Option<Pos> {
    // like VS Code, spaces / tabs after the caret go alone (not with the word after them)
    let line = lines[cur.0].as_ref();
    let ws = line[bidx(line, cur.1)..].chars().take_while(|c| *c == ' ' || *c == '\t').count();
    let len = char_len(line);
    if ws > 0 {
        Some((cur.0, cur.1 + ws))
    } else if cur.1 < len {
        // to the end of the word after
        Some((cur.0, next_word(line, cur.1).map_or(len, |w| w.end)))
    } else if cur.0 + 1 < lines.len() {
        // at a line's end: the line break and the indentation after it
        let next = lines[cur.0 + 1].as_ref();
        Some((cur.0 + 1, next_word(next, 0).map_or(char_len(next), |w| w.start)))
    } else {
        None
    }
}

/// The word (or run of spaces / punctuation) at char column `col` of a non-empty `line`, as
/// (start, end) columns: what a double-click selects.
pub fn word_at(line: &str, col: usize) -> (usize, usize) {
    let chars: Vec<char> = line.chars().collect();
    if chars.is_empty() {
        return (0, 0);
    }
    let at = col.min(chars.len() - 1);
    let c = class(chars[at]);
    let (mut s, mut e) = (at, at + 1);
    while s > 0 && class(chars[s - 1]) == c {
        s -= 1;
    }
    while e < chars.len() && class(chars[e]) == c {
        e += 1;
    }
    (s, e)
}

/// Position after `text` inserted at `start`.
pub fn end_of(start: Pos, text: &str) -> Pos {
    match text.rsplit_once('\n') {
        None => (start.0, start.1 + char_len(text)),
        Some((_, last)) => (start.0 + text.matches('\n').count(), char_len(last)),
    }
}

/// Where a range from `s` to `e` goes when the text from `a` to `b` is replaced by text ending
/// at `new_end`: like VS Code's decorations that grow when typing at their edges, text inserted
/// at either end joins the range, and an end inside the replaced text goes to its start (`s`) or
/// past the new text (`e`).
pub fn shift_range((s, e): (Pos, Pos), a: Pos, b: Pos, new_end: Pos) -> (Pos, Pos) {
    let after = |p: Pos| {
        if p.0 == b.0 {
            (new_end.0, p.1 - b.1 + new_end.1)
        } else {
            (p.0 + new_end.0 - b.0, p.1)
        }
    };
    let s = if s <= a {
        s
    } else if s < b {
        a
    } else {
        after(s)
    };
    let e = if e < a { e } else { after(e.max(b)) };
    (s, e)
}

/// Number of chars between `a` and `b` (ordered), a line break counting as one.
pub fn range_len(lines: &[String], a: Pos, b: Pos) -> usize {
    if a.0 == b.0 {
        return b.1.saturating_sub(a.1);
    }
    let mut n = char_len(&lines[a.0]).saturating_sub(a.1) + 1 + b.1;
    for l in &lines[a.0 + 1..b.0] {
        n += char_len(l) + 1;
    }
    n
}

/// Text between `a` and `b` (ordered), lines joined with '\n'.
pub fn text_range(lines: &[String], a: Pos, b: Pos) -> String {
    if a.0 == b.0 {
        let l = &lines[a.0];
        return l[bidx(l, a.1)..bidx(l, b.1)].to_string();
    }
    let first = &lines[a.0];
    let mut out = first[bidx(first, a.1)..].to_string();
    for l in &lines[a.0 + 1..b.0] {
        out.push('\n');
        out.push_str(l);
    }
    out.push('\n');
    let last = &lines[b.0];
    out.push_str(&last[..bidx(last, b.1)]);
    out
}

/// Replaces the text between `a` and `b` (ordered) with `text`; returns the end of the
/// inserted text.
pub fn replace(lines: &mut Vec<String>, a: Pos, b: Pos, text: &str) -> Pos {
    let head = lines[a.0][..bidx(&lines[a.0], a.1)].to_string();
    let tail = lines[b.0][bidx(&lines[b.0], b.1)..].to_string();
    let parts: Vec<&str> = text.split('\n').collect();
    let n = parts.len();
    let new_lines: Vec<String> = parts
        .iter()
        .enumerate()
        .map(|(k, p)| {
            let mut s = String::with_capacity(p.len() + if k == 0 { head.len() } else { 0 } + if k == n - 1 { tail.len() } else { 0 });
            if k == 0 {
                s.push_str(&head);
            }
            s.push_str(p);
            if k == n - 1 {
                s.push_str(&tail);
            }
            s
        })
        .collect();
    lines.splice(a.0..=b.0, new_lines);
    end_of(a, text)
}

/// The smallest edit of whole lines that turns `old` into `new`: (from, to, text) for `apply`,
/// None when they are the same. The lines both start and end with stay out of it, so the undo
/// step of a reload holds only what changed.
pub fn diff_lines(old: &[String], new: &[String]) -> Option<(Pos, Pos, String)> {
    let (no, nn) = (old.len(), new.len());
    let p = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    if p == no && p == nn {
        return None;
    }
    let q = old[p..].iter().rev().zip(new[p..].iter().rev()).take_while(|(a, b)| a == b).count();
    let (mid_old, mid_new) = (p..no - q, &new[p..nn - q]);
    let joined = mid_new.join("\n");
    let len = |l: usize| char_len(&old[l]);
    Some(match (mid_old.is_empty(), mid_new.is_empty()) {
        // lines changed: their text
        (false, false) => ((p, 0), (no - q - 1, len(no - q - 1)), joined),
        // lines added: before the first line kept at the end, or after the last one
        (true, _) if q > 0 => ((p, 0), (p, 0), joined + "\n"),
        (true, _) => ((p - 1, len(p - 1)), (p - 1, len(p - 1)), format!("\n{joined}")),
        // lines removed, with one line break
        (false, true) if q > 0 => ((p, 0), (no - q, 0), String::new()),
        (false, true) => ((p - 1, len(p - 1)), (no - 1, len(no - 1)), String::new()),
    })
}

/// Decodes file bytes for the editor: (text, encoding, lossless). Returns None for binary
/// content. `lossless` is false when invalid sequences were replaced, so saving would
/// change bytes the user didn't touch.
pub fn decode(bytes: &[u8]) -> Option<(String, Enc, bool)> {
    // UTF-32 (its BOM starts like UTF-16 LE's) is not decoded: shown as binary, so it is never
    // edited and saved as UTF-16
    if bytes.starts_with(&[0xFF, 0xFE, 0, 0]) || bytes.starts_with(&[0, 0, 0xFE, 0xFF]) {
        return None;
    }
    for (bom, enc) in [([0xFF, 0xFE], Enc::Utf16Le), ([0xFE, 0xFF], Enc::Utf16Be)] {
        if bytes.starts_with(&bom) {
            let (s, ok) = decode_as(bytes, enc);
            return Some((s, enc, ok));
        }
    }
    let (body, enc) = match bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        Some(b) => (b, Enc::Utf8Bom),
        None => (bytes, Enc::Utf8),
    };
    if crate::git::is_binary(body) {
        return None;
    }
    match std::str::from_utf8(body) {
        Ok(s) => Some((s.to_string(), enc, true)),
        Err(_) => Some((String::from_utf8_lossy(body).into_owned(), enc, false)),
    }
}

/// Decodes file bytes with encoding `enc` (Reopen with Encoding; a BOM of that encoding is
/// skipped): (text, lossless).
pub fn decode_as(bytes: &[u8], enc: Enc) -> (String, bool) {
    match enc {
        Enc::Utf8 | Enc::Utf8Bom => {
            let body = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
            match std::str::from_utf8(body) {
                Ok(s) => (s.to_string(), true),
                Err(_) => (String::from_utf8_lossy(body).into_owned(), false),
            }
        }
        Enc::Utf16Le | Enc::Utf16Be => {
            let be = enc == Enc::Utf16Be;
            let body = bytes.strip_prefix(if be { &[0xFE, 0xFF] } else { &[0xFF, 0xFE] }).unwrap_or(bytes);
            let units: Vec<u16> = body.chunks_exact(2).map(|c| if be { u16::from_be_bytes([c[0], c[1]]) } else { u16::from_le_bytes([c[0], c[1]]) }).collect();
            let ok = body.len() % 2 == 0 && char::decode_utf16(units.iter().copied()).all(|r| r.is_ok());
            (String::from_utf16_lossy(&units), ok)
        }
    }
}

/// The bytes written when saving `lines`.
pub fn encode(lines: &[String], enc: Enc, crlf: bool) -> Vec<u8> {
    encode_text(&lines.join(if crlf { "\r\n" } else { "\n" }), enc)
}

/// The bytes of `text` (line breaks included) in encoding `enc`.
pub fn encode_text(text: &str, enc: Enc) -> Vec<u8> {
    let text = text.to_string();
    match enc {
        Enc::Utf8 => text.into_bytes(),
        Enc::Utf8Bom => {
            let mut v = vec![0xEF, 0xBB, 0xBF];
            v.extend_from_slice(text.as_bytes());
            v
        }
        Enc::Utf16Le | Enc::Utf16Be => {
            let be = enc == Enc::Utf16Be;
            let mut v = if be { vec![0xFE, 0xFF] } else { vec![0xFF, 0xFE] };
            for u in text.encode_utf16() {
                v.extend_from_slice(&if be { u.to_be_bytes() } else { u.to_le_bytes() });
            }
            v
        }
    }
}

// ------------------------------------------------------------------ FileView editing

impl FileView {
    pub(crate) fn clamp(&self, p: Pos) -> Pos {
        let line = p.0.min(self.lines.len().saturating_sub(1));
        (line, p.1.min(char_len(&self.lines[line])))
    }

    /// The selection, ordered (None when it is empty).
    pub fn sel(&self) -> Option<(Pos, Pos)> {
        let (a, b) = (self.ed.anchor, self.ed.cur);
        if a == b {
            None
        } else {
            Some((a.min(b), a.max(b)))
        }
    }

    pub fn selected_text(&self) -> Option<String> {
        self.sel().map(|(a, b)| text_range(&self.lines, a, b))
    }

    /// Every change of the text (edits, undo and redo) goes through here: it replaces the text
    /// between `a` and `b` (ordered) with `text`, moves the find scope along and returns the end
    /// of the inserted text.
    fn replace_text(&mut self, a: Pos, b: Pos, text: &str) -> Pos {
        let end = replace(&mut self.lines, a, b, text);
        self.ed.version += 1;
        if let Some(sc) = self.ed.find_scope.as_mut() {
            *sc = shift_range(*sc, a, b, end);
        }
        end
    }

    fn apply(&mut self, a: Pos, b: Pos, text: &str, kind: EditKind) {
        let (a, b) = (self.clamp(a.min(b)), self.clamp(a.max(b)));
        let old = text_range(&self.lines, a, b);
        if old.is_empty() && text.is_empty() {
            return;
        }
        let before = (self.ed.cur, self.ed.anchor);
        let end = self.replace_text(a, b, text);
        let ed = &mut self.ed;
        if ed.saved_at.is_some_and(|s| s > ed.undo.len()) {
            ed.saved_at = None;
        }
        let merged = match ed.undo.last_mut() {
            Some(last) if !ed.seal && last.kind == kind => match kind {
                // typing, also over the text after the caret (overtype mode): the replaced text
                // follows the last step's in the old text
                EditKind::Type if !text.contains('\n') && !old.contains('\n') && end_of(last.at, &last.new) == a => {
                    last.new.push_str(text);
                    last.old.push_str(&old);
                    true
                }
                EditKind::Back if text.is_empty() && last.new.is_empty() && b == last.at && !old.contains('\n') => {
                    last.at = a;
                    last.old.insert_str(0, &old);
                    true
                }
                EditKind::Del if text.is_empty() && last.new.is_empty() && a == last.at && !old.contains('\n') => {
                    last.old.push_str(&old);
                    true
                }
                _ => false,
            },
            _ => false,
        };
        if !merged {
            self.push_undo(Edit { at: a, old, new: text.to_string(), before, kind, eol: false });
        }
        let ed = &mut self.ed;
        ed.redo.clear();
        // a word and the space after it are one undo step, like VS Code
        ed.seal = kind == EditKind::Other || text.contains('\n') || (kind == EditKind::Type && text.ends_with([' ', '\t']));
        ed.cur = end;
        ed.anchor = end;
        ed.want_vcol = None;
    }

    fn push_undo(&mut self, e: Edit) {
        let ed = &mut self.ed;
        ed.undo.push(e);
        if ed.undo.len() > MAX_UNDO {
            ed.undo.remove(0);
            ed.saved_at = ed.saved_at.and_then(|s| s.checked_sub(1));
        }
    }

    /// Change End of Line Sequence: the line ending the file is saved with, as an undo step
    /// that makes the file dirty, like VS Code.
    pub fn set_eol(&mut self, crlf: bool) {
        if self.ed.crlf == crlf || !self.ed.editable {
            return;
        }
        if self.ed.saved_at.is_some_and(|s| s > self.ed.undo.len()) {
            self.ed.saved_at = None;
        }
        let before = (self.ed.cur, self.ed.anchor);
        self.push_undo(Edit { at: (0, 0), old: String::new(), new: String::new(), before, kind: EditKind::Other, eol: true });
        self.ed.redo.clear();
        self.ed.crlf = crlf;
        self.ed.seal = true;
    }

    pub fn undo(&mut self) -> bool {
        let Some(e) = self.ed.undo.pop() else { return false };
        if e.eol {
            self.ed.crlf = !self.ed.crlf;
            self.ed.redo.push(e);
            self.ed.seal = true;
            return true;
        }
        let end = end_of(e.at, &e.new);
        self.replace_text(e.at, end, &e.old);
        self.ed.cur = e.before.0;
        self.ed.anchor = e.before.1;
        self.ed.cur = self.clamp(self.ed.cur);
        self.ed.anchor = self.clamp(self.ed.anchor);
        self.ed.redo.push(e);
        self.ed.seal = true;
        self.ed.want_vcol = None;
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(e) = self.ed.redo.pop() else { return false };
        if e.eol {
            self.ed.crlf = !self.ed.crlf;
            self.ed.undo.push(e);
            self.ed.seal = true;
            return true;
        }
        let end = end_of(e.at, &e.old);
        let to = self.replace_text(e.at, end, &e.new);
        self.ed.cur = to;
        self.ed.anchor = to;
        self.ed.undo.push(e);
        self.ed.seal = true;
        self.ed.want_vcol = None;
        true
    }

    /// Replaces the text between `a` and `b` with `text` as one undo step (Replace / Replace All).
    pub fn edit_range(&mut self, a: Pos, b: Pos, text: &str) {
        self.apply(a, b, text, EditKind::Other);
    }

    pub fn mark_clean(&mut self) {
        self.ed.saved_at = Some(self.ed.undo.len());
        self.ed.seal = true;
    }

    /// A reload of a read-only view (a file with merge conflicts reloads on every status
    /// refresh): while its text is the same, the selection and the conflict F7 went to last
    /// stay, like a diff's selection.
    pub fn keep_readonly_state(&mut self, old: &FileView) {
        if self.ed.editable || old.ed.editable || self.path != old.path || self.lines != old.lines {
            return;
        }
        self.ed.cur = old.ed.cur;
        self.ed.anchor = old.ed.anchor;
        self.nav = old.nav;
    }

    /// Takes in the text of `new`, a reload of this clean file after it changed on disk, as
    /// one undo step, like VS Code: Ctrl+Z brings the old text back, the view stays clean, and
    /// the caret stays on its text. False (nothing done) when the reload has to replace the
    /// view instead.
    pub fn reload_from(&mut self, new: &mut FileView) -> bool {
        let fits = self.ed.editable && new.ed.editable && !self.ed.dirty() && self.path == new.path && self.change.is_none() && new.change.is_none() && self.conflicts.is_empty() && new.conflicts.is_empty();
        if !fits {
            return false;
        }
        if let Some((a, b, text)) = diff_lines(&self.lines, &new.lines) {
            let (cur, anchor) = (self.ed.cur, self.ed.anchor);
            self.ed.seal = true;
            self.apply(a, b, &text, EditKind::Other);
            let end = self.ed.cur;
            let keep = |p: Pos| shift_range((p, p), a, b, end).0;
            self.ed.cur = self.clamp(keep(cur));
            self.ed.anchor = self.clamp(keep(anchor));
        }
        self.ed.enc = new.ed.enc;
        self.ed.crlf = new.ed.crlf;
        self.mtime = new.mtime;
        self.mark_clean();
        true
    }

    /// Cursor Undo: remembers the caret / selection before it moved (not by an edit), keeping
    /// the last 50 like VS Code. Called after caret moves; a move this missed (Go to Line, a
    /// find match) is caught on the next call, as the state it saw last differs.
    pub fn track_cursor(&mut self) {
        let ed = &mut self.ed;
        let now = (ed.cur, ed.anchor, ed.version);
        if let Some((c, a, v)) = ed.cursor_seen {
            if v == now.2 && (c, a) != (now.0, now.1) && ed.cursor_hist.last() != Some(&(c, a)) {
                ed.cursor_hist.push((c, a));
                if ed.cursor_hist.len() > 50 {
                    ed.cursor_hist.remove(0);
                }
            }
        }
        ed.cursor_seen = Some(now);
    }

    /// Cursor Undo (Ctrl+U): back to the caret / selection before the last move.
    pub fn cursor_undo(&mut self) -> bool {
        self.track_cursor();
        let Some((c, a)) = self.ed.cursor_hist.pop() else { return false };
        self.ed.cur = self.clamp(c);
        self.ed.anchor = self.clamp(a);
        self.ed.want_vcol = None;
        self.ed.seal = true;
        self.ed.cursor_seen = Some((self.ed.cur, self.ed.anchor, self.ed.version));
        true
    }

    /// Moves the caret; `extend` keeps the anchor (Shift).
    pub fn move_to(&mut self, p: Pos, extend: bool) {
        let p = self.clamp(p);
        self.ed.cur = p;
        if !extend {
            self.ed.anchor = p;
        }
        self.ed.seal = true;
    }

    fn insert(&mut self, text: &str, kind: EditKind) {
        let (a, b) = self.sel().unwrap_or((self.ed.cur, self.ed.cur));
        let kind = if a != b { EditKind::Other } else { kind };
        self.apply(a, b, text, kind);
    }

    pub fn type_text(&mut self, text: &str) {
        let kind = if text.chars().count() == 1 && text != "\n" { EditKind::Type } else { EditKind::Other };
        self.insert(text, kind);
    }

    /// Typing or pasting in overtype mode (Insert): text on one line replaces as many chars
    /// after the caret, up to the end of the line; a selection or several lines are inserted
    /// as usual, like VS Code.
    pub fn overtype_text(&mut self, text: &str) {
        let cur = self.ed.cur;
        if self.sel().is_some() || text.contains('\n') {
            return self.type_text(text);
        }
        let n = text.chars().count();
        let end = (cur.1 + n).min(char_len(&self.lines[cur.0]));
        let kind = if n == 1 { EditKind::Type } else { EditKind::Other };
        self.apply(cur, (cur.0, end), text, kind);
    }

    /// Ctrl+Left (VS Code's cursorWordLeft): see `word_left`.
    pub fn word_left(&self, p: Pos) -> Pos {
        word_left(&self.lines, p)
    }

    /// Ctrl+Right (VS Code's cursorWordEndRight): see `word_right`.
    pub fn word_right(&self, p: Pos) -> Pos {
        word_right(&self.lines, p)
    }

    /// Up / Down (`delta` rows, a page for Page Up / Down): the position `delta` visual rows
    /// away (lines without word wrap, `cols` with it), at the column the caret had when it
    /// started moving up or down. One row past the first / last line goes to its start / end.
    pub fn vmove(&mut self, cols: Option<usize>, delta: isize) -> Pos {
        let cur = self.ed.cur;
        let last = self.lines.len() - 1;
        let mut segs = self.segs(cur.0, cols);
        let mut k = crate::wrap::seg_of(&segs, cur.1);
        let lines = &self.lines;
        // the screen column in the row, past a continuation row's indentation
        let want = *self.ed.want_vcol.get_or_insert_with(|| segs[k].x + vcol(&lines[cur.0], cur.1) - segs[k].vs);
        let mut line = cur.0;
        for _ in 0..delta.unsigned_abs() {
            if delta < 0 {
                if k > 0 {
                    k -= 1;
                } else if line > 0 {
                    line -= 1;
                    segs = self.segs(line, cols);
                    k = segs.len() - 1;
                } else if delta == -1 {
                    return (0, 0);
                } else {
                    break;
                }
            } else if k + 1 < segs.len() {
                k += 1;
            } else if line < last {
                line += 1;
                segs = self.segs(line, cols);
                k = 0;
            } else if delta == 1 {
                return (last, char_len(&self.lines[last]));
            } else {
                break;
            }
        }
        (line, crate::wrap::col_in_seg(&self.lines[line], &segs, k, want * 2))
    }

    /// Home (VS Code's cursorHome): on a wrapped line's continuation row, the row's first
    /// non-blank char first; otherwise smart Home on the line: its first non-blank char, then
    /// column 0.
    pub fn home_pos(&self, cols: Option<usize>) -> Pos {
        let cur = self.ed.cur;
        let line = &self.lines[cur.0];
        let first = line.chars().take_while(|c| *c == ' ' || *c == '\t').count();
        let segs = self.segs(cur.0, cols);
        let k = crate::wrap::seg_of(&segs, cur.1);
        if k > 0 {
            let g = segs[k];
            let row_first = g.s + line[bidx(line, g.s)..].chars().take(g.e - g.s).take_while(|c| *c == ' ' || *c == '\t').count();
            let row_first = if row_first == g.e { g.s } else { row_first };
            if cur.1 != row_first {
                return (cur.0, row_first);
            }
        }
        (cur.0, if cur.1 == first { 0 } else { first })
    }

    /// End (VS Code's cursorEnd): on a wrapped line's row other than the last, the row's end
    /// first (before its last char, which the caret can't follow on the same row), then the
    /// line's end.
    pub fn end_pos(&self, cols: Option<usize>) -> Pos {
        let cur = self.ed.cur;
        let len = char_len(&self.lines[cur.0]);
        let segs = self.segs(cur.0, cols);
        let k = crate::wrap::seg_of(&segs, cur.1);
        if k + 1 < segs.len() && segs[k].e > segs[k].s && cur.1 != segs[k].e - 1 {
            return (cur.0, segs[k].e - 1);
        }
        (cur.0, len)
    }

    /// Up / Down / Page Up / Page Down without Shift on a selection: like VS Code, the caret
    /// moves from the selection's start (`up`) or end, not from where the caret is.
    pub fn collapse_for_vmove(&mut self, up: bool) {
        let Some((a, b)) = self.sel() else { return };
        let p = if up { a } else { b };
        // the column kept while moving up / down belongs to the caret
        if p != self.ed.cur {
            self.ed.want_vcol = None;
        }
        self.ed.cur = p;
        self.ed.anchor = p;
    }

    /// Selects the word (or run of spaces / punctuation) at `p`.
    pub fn select_word(&mut self, p: Pos) {
        let p = self.clamp(p);
        if self.lines[p.0].is_empty() {
            self.move_to(p, false);
            return;
        }
        let (s, e) = word_at(&self.lines[p.0], p.1);
        self.ed.anchor = (p.0, s);
        self.ed.cur = (p.0, e);
        self.ed.seal = true;
    }

    /// Selects line `l` with its line break (triple click).
    pub fn select_line(&mut self, l: usize) {
        let l = l.min(self.lines.len() - 1);
        self.ed.anchor = (l, 0);
        self.ed.cur = if l + 1 < self.lines.len() { (l + 1, 0) } else { (l, char_len(&self.lines[l])) };
        self.ed.seal = true;
    }

    pub fn select_all(&mut self) {
        let last = self.lines.len() - 1;
        self.ed.anchor = (0, 0);
        self.ed.cur = (last, char_len(&self.lines[last]));
        self.ed.seal = true;
        self.ed.want_vcol = None;
    }

    /// Backspace (`word`: Ctrl+Backspace).
    pub fn backspace(&mut self, word: bool) {
        if let Some((a, b)) = self.sel() {
            self.apply(a, b, "", EditKind::Other);
            return;
        }
        let cur = self.ed.cur;
        let from = if word {
            match word_delete_left(&self.lines, cur) {
                Some(p) => p,
                None => return,
            }
        } else if cur.1 > 0 {
            (cur.0, cur.1 - 1)
        } else if cur.0 > 0 {
            (cur.0 - 1, char_len(&self.lines[cur.0 - 1]))
        } else {
            return;
        };
        self.apply(from, cur, "", if word { EditKind::Other } else { EditKind::Back });
    }

    /// Delete (`word`: Ctrl+Delete).
    pub fn delete(&mut self, word: bool) {
        if let Some((a, b)) = self.sel() {
            self.apply(a, b, "", EditKind::Other);
            return;
        }
        let cur = self.ed.cur;
        let to = if word {
            match word_delete_right(&self.lines, cur) {
                Some(p) => p,
                None => return,
            }
        } else if cur.1 < char_len(&self.lines[cur.0]) {
            (cur.0, cur.1 + 1)
        } else if cur.0 + 1 < self.lines.len() {
            (cur.0 + 1, 0)
        } else {
            return;
        };
        self.apply(cur, to, "", if word { EditKind::Other } else { EditKind::Del });
    }

    /// Enter: a new line with the current line's indentation.
    pub fn newline(&mut self) {
        let start = self.sel().map(|s| s.0).unwrap_or(self.ed.cur);
        let line = &self.lines[start.0];
        let indent: String = line.chars().take(start.1).take_while(|c| *c == ' ' || *c == '\t').collect();
        self.insert(&format!("\n{indent}"), EditKind::Other);
    }

    /// Ctrl+Enter / Ctrl+Shift+Enter: a new line below / above the caret's line with its
    /// indentation, wherever the caret is in the line (one undo step).
    pub fn newline_beside(&mut self, above: bool) {
        let l = self.ed.cur.0;
        let indent: String = self.lines[l].chars().take_while(|c| *c == ' ' || *c == '\t').collect();
        if above {
            self.apply((l, 0), (l, 0), &format!("{indent}\n"), EditKind::Other);
            let p = (l, char_len(&indent));
            self.ed.cur = p;
            self.ed.anchor = p;
        } else {
            let end = (l, char_len(&self.lines[l]));
            self.apply(end, end, &format!("\n{indent}"), EditKind::Other);
        }
    }

    /// Tab / Shift+Tab: indents or outdents the selected lines; Tab without a multi-line
    /// selection inserts one indentation unit.
    pub fn indent(&mut self, outdent: bool) {
        let sel = self.sel();
        // like VS Code, a selection of one whole line indents it too (only a part of a line is
        // replaced by the indentation)
        let multi = matches!(sel, Some((a, b)) if a.0 != b.0 || (a.1 == 0 && b.1 == char_len(&self.lines[b.0])));
        if !outdent && !multi {
            let unit = if self.ed.indent == "\t" {
                "\t".to_string()
            } else {
                // spaces up to the next indentation stop
                let n = self.ed.indent.len();
                // from where the text goes: the start of a (part of a line) selection
                let at = sel.map(|s| s.0).unwrap_or(self.ed.cur);
                let v = vcol(&self.lines[at.0], at.1);
                " ".repeat(n - v % n)
            };
            self.insert(&unit, EditKind::Other);
            return;
        }
        self.shift_lines(outdent);
    }

    /// Indents or outdents the lines of the selection (the caret's line without one) by one
    /// tab stop: Tab / Shift+Tab on lines, Indent Line / Outdent Line (Ctrl+] / Ctrl+[).
    pub fn shift_lines(&mut self, outdent: bool) {
        let sel = self.sel();
        let (a, b) = sel.unwrap_or((self.ed.cur, self.ed.cur));
        // a selection ending at column 0 doesn't include that line
        let last = if b.0 > a.0 && b.1 == 0 { b.0 - 1 } else { b.0 };
        // like VS Code, empty lines are indented only when the selection covers one line
        let empty_too = a.0 == last;
        let tabs = self.ed.indent == "\t";
        // (old, new) indentation length of each line, in chars (indentation is ASCII)
        let mut lens: Vec<(usize, usize)> = Vec::with_capacity(last - a.0 + 1);
        let mut out: Vec<String> = Vec::with_capacity(last - a.0 + 1);
        for l in &self.lines[a.0..=last] {
            let n = l.len() - l.trim_start_matches([' ', '\t']).len();
            let skip = if outdent { n == 0 } else { l.is_empty() && !empty_too };
            let new = if skip { l[..n].to_string() } else { shift_indent(&l[..n], outdent, tabs, self.ed.indent.len()) };
            lens.push((n, new.len()));
            out.push(format!("{new}{}", &l[n..]));
        }
        if out.iter().zip(&self.lines[a.0..=last]).all(|(o, l)| o == l) {
            return;
        }
        let end_col = char_len(&self.lines[last]);
        let text = out.join("\n");
        let (cur, anchor) = (self.ed.cur, self.ed.anchor);
        self.apply((a.0, 0), (last, end_col), &text, EditKind::Other);
        // keep the selection on the same text: a column after the old indentation moves with the
        // text, one inside it stays put (as far as the new indentation goes)
        let adj = |p: Pos| -> Pos {
            if p.0 < a.0 || p.0 > last {
                return p;
            }
            let (o, n) = lens[p.0 - a.0];
            (p.0, if p.1 >= o { p.1 - o + n } else { p.1.min(n) })
        };
        let (mut c, mut an) = (adj(cur), adj(anchor));
        // like VS Code, the start of a selection that starts in the indentation doesn't move right:
        // the indentation added after it joins the selection
        if sel.is_some() && a.1 <= lens[0].0 {
            let start = if cur <= anchor { &mut c } else { &mut an };
            start.1 = start.1.min(a.1);
        }
        self.ed.cur = self.clamp(c);
        self.ed.anchor = self.clamp(an);
    }

    /// Text the clipboard gets for Copy / Cut: the selection, or the whole line.
    pub fn copy_text(&self) -> String {
        match self.selected_text() {
            Some(t) => t.replace('\n', "\r\n"),
            None => format!("{}\r\n", self.lines[self.ed.cur.0]),
        }
    }

    /// Pastes a whole line copied without a selection above the caret's line, like VS Code
    /// (the caret stays on its text).
    pub fn paste_line(&mut self, text: &str) {
        let cur = self.ed.cur;
        self.apply((cur.0, 0), (cur.0, 0), text, EditKind::Other);
        let p = (cur.0 + text.matches('\n').count(), cur.1);
        self.ed.cur = p;
        self.ed.anchor = p;
    }

    pub fn cut(&mut self) {
        if let Some((a, b)) = self.sel() {
            self.apply(a, b, "", EditKind::Other);
            return;
        }
        let l = self.ed.cur.0;
        if self.lines.len() == 1 {
            let end = char_len(&self.lines[0]);
            self.apply((0, 0), (0, end), "", EditKind::Other);
        } else if l + 1 < self.lines.len() {
            self.apply((l, 0), (l + 1, 0), "", EditKind::Other);
        } else {
            let prev = char_len(&self.lines[l - 1]);
            let end = char_len(&self.lines[l]);
            self.apply((l - 1, prev), (l, end), "", EditKind::Other);
        }
    }
}

/// Clipboard sequence number after the last Copy / Cut without a selection (a whole line),
/// so pasting exactly that clipboard goes above the caret's line instead of splitting it.
/// Any later copy, here or in another app, changes the number.
static LINE_CLIP: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

fn clipboard_seq() -> u32 {
    unsafe { windows_sys::Win32::System::DataExchange::GetClipboardSequenceNumber() }
}

fn set_line_clip(whole_line: bool) {
    LINE_CLIP.store(if whole_line { clipboard_seq() } else { 0 }, std::sync::atomic::Ordering::Relaxed);
}

/// The file was changed on disk since the view loaded it (a deleted file is just saved again).
pub(crate) fn changed_on_disk(root: &Path, f: &FileView) -> bool {
    let disk = crate::explorer::mtime(root, &f.path);
    disk.is_some() && f.mtime.is_some() && disk != f.mtime
}

/// Writes the view's text to disk and marks it saved.
pub fn write_view(root: &Path, f: &mut FileView) -> Result<(), String> {
    let bytes = encode(&f.lines, f.ed.enc, f.ed.crlf);
    let abs = root.join(&f.path);
    // the folder may have been deleted while the file was open with unsaved changes
    if let Some(dir) = abs.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    std::fs::write(&abs, bytes).map_err(|e| format!("Failed to save '{}': {e}", f.title))?;
    f.mtime = crate::explorer::mtime(root, &f.path);
    f.mark_clean();
    Ok(())
}

// ------------------------------------------------------------------ App: editor input

impl App {
    /// The active view is a file that can be edited.
    pub fn editable_view(&self) -> bool {
        matches!(&self.view, MainView::File(f) if f.ed.editable)
    }

    /// Typing goes to the file editor.
    pub fn editor_focused(&self) -> bool {
        self.overlay.is_none() && self.focus == Focus::Main && self.editable_view() && unsafe { GetFocus() } == self.hwnd
    }

    pub(crate) fn fv(&mut self) -> Option<&mut FileView> {
        match &mut self.view {
            MainView::File(f) if f.ed.editable => Some(f),
            _ => None,
        }
    }

    /// The active file view, editable or not, for what only selects text (a read-only view,
    /// like a file with merge conflicts, selects and copies text like the diff viewer).
    pub(crate) fn fv_sel(&mut self) -> Option<&mut FileView> {
        match &mut self.view {
            MainView::File(f) if !f.lines.is_empty() => Some(f),
            _ => None,
        }
    }

    /// The selected text of a read-only file view, with CRLF line breaks (None when nothing is
    /// selected or the view is editable: the editor copies through `editor_key`).
    pub fn readonly_selection(&self) -> Option<String> {
        match &self.view {
            MainView::File(f) if !f.ed.editable => f.selected_text().filter(|t| !t.is_empty()).map(|t| t.replace('\n', "\r\n")),
            _ => None,
        }
    }

    /// Ctrl+C in a read-only file view: copies the selection.
    pub fn copy_readonly_selection(&mut self) {
        if let Some(t) = self.readonly_selection() {
            win::set_clipboard(self.hwnd, &t);
        }
    }

    /// Ctrl+A in a read-only file view: selects all its text.
    pub fn select_all_readonly(&mut self) {
        if let MainView::File(f) = &mut self.view {
            if !f.ed.editable && !f.lines.is_empty() {
                f.select_all();
                self.invalidate();
            }
        }
    }

    /// Width of the line number gutter of a file view with `n` lines.
    pub fn gutter_w(&self, n: usize) -> i32 {
        (n.to_string().len() as i32).max(3) * self.fonts.mono_w + self.s(16)
    }

    /// Left edge of a file view's text (scrolled).
    pub fn text_x0(&self, n: usize) -> i32 {
        self.l.main_body.left + self.gutter_w(n) + self.s(4) - self.hscroll
    }

    /// A client point on the caret's row, just right of the caret (for Shift+F10 and the Menu
    /// key), once the caret is scrolled into view; None without an editable file.
    pub fn editor_caret_point(&mut self) -> Option<(i32, i32)> {
        let MainView::File(f) = &self.view else { return None };
        if !f.ed.editable {
            return None;
        }
        self.reveal_caret();
        let MainView::File(f) = &self.view else { return None };
        let (cur, n) = (f.ed.cur, f.lines.len());
        let line = &f.lines[cur.0];
        let mw = self.fonts.mono_w;
        let (v, x) = match self.wrap_cols().filter(|_| self.wrap_map().is_some()) {
            Some(cols) => {
                let segs = f.segs(cur.0, Some(cols));
                let k = crate::wrap::seg_of(&segs, cur.1);
                let g = segs[k];
                (crate::wrap::vrow(self.wrap_map(), cur.0) + k, (g.x + vcol(line, cur.1)).saturating_sub(g.vs) as i32 * mw)
            }
            None => (crate::wrap::vrow(self.wrap_map(), cur.0), vcol(line, cur.1) as i32 * mw),
        };
        let body = self.l.main_body;
        let lh = self.line_h();
        let y = body.top + self.s(4) + v as i32 * lh - self.scroll[Area::Main as usize] + lh / 2;
        let x = self.text_x0(n) + x + mw;
        Some((x.clamp(body.left, body.right - self.s(14)), y.clamp(body.top, body.bottom - 1)))
    }

    /// Scrolls so the caret is visible.
    pub fn reveal_caret(&mut self) {
        let (line, x, n) = match &self.view {
            MainView::File(f) if f.ed.editable => (f.ed.cur.0, vcol(&f.lines[f.ed.cur.0], f.ed.cur.1) as i32 * self.fonts.mono_w, f.lines.len()),
            _ => return,
        };
        self.clamp_scroll(Area::Main);
        // wrapped: the caret's visual row, and nothing to scroll sideways
        if let Some(cols) = self.wrap_cols().filter(|_| self.wrap_map().is_some()) {
            let MainView::File(f) = &self.view else { return };
            let segs = f.segs(line, Some(cols));
            let v = crate::wrap::vrow(self.wrap_map(), line) + crate::wrap::seg_of(&segs, f.ed.cur.1);
            self.reveal_vrow(v);
            self.hscroll = 0;
            return;
        }
        self.reveal_row(Area::Main, line);
        let body = self.l.main_body;
        let mw = self.fonts.mono_w;
        let view_w = (rw(&body) - self.gutter_w(n) - self.s(4) - self.s(12)).max(mw * 4);
        if x < self.hscroll {
            self.hscroll = (x - mw * 4).max(0);
        } else if x + mw * 2 > self.hscroll + view_w {
            self.hscroll = x + mw * 6 - view_w;
        }
    }

    /// Called after a change to the text: pins a preview tab (an edited file stays open,
    /// like VS Code) and keeps the caret visible.
    pub(crate) fn after_edit(&mut self) {
        if let Some(t) = self.tabs.get_mut(self.tab_active) {
            t.preview = false;
        }
        // the Search view's results follow the edited text, once typing pauses
        self.search_note_edit();
        self.after_move();
    }

    pub(crate) fn after_move(&mut self) {
        if let Some(f) = self.fv() {
            f.track_cursor();
        }
        self.reveal_caret();
        self.invalidate();
    }

    /// Text position under the mouse.
    pub fn editor_pos_at(&self, x: i32, y: i32) -> Option<Pos> {
        let MainView::File(f) = &self.view else { return None };
        if f.lines.is_empty() {
            return None;
        }
        let body = self.l.main_body;
        let lh = self.line_h();
        let top = body.top + self.s(4);
        let v = ((y - top + self.scroll[Area::Main as usize]).max(0) / lh) as usize;
        let m = self.wrap_map();
        let (row, sub) = crate::wrap::row_at(m, v);
        // the rows of a file with merge conflicts include their action rows: one goes to the
        // start of its conflict's first line
        let (line, sub) = match f.row_kind(row) {
            Some((true, li)) => return Some((li, 0)),
            Some((false, li)) => (li, sub),
            None => (f.lines.len() - 1, sub),
        };
        let rel = x - self.text_x0(f.lines.len());
        let half = ((rel.max(0) * 2) / self.fonts.mono_w.max(1)) as usize;
        if let Some(cols) = self.wrap_cols().filter(|_| m.is_some()) {
            let segs = f.segs(line, Some(cols));
            return Some((line, crate::wrap::col_in_seg(&f.lines[line], &segs, sub.min(segs.len() - 1), half)));
        }
        Some((line, col_at_vcol(&f.lines[line], half)))
    }

    pub fn editor_click(&mut self, x: i32, y: i32, shift: bool) {
        self.focus = Focus::Main;
        // a change marker in the gutter opens the change's menu
        if !shift && self.qd_click(x, y) {
            return;
        }
        let Some(p) = self.editor_pos_at(x, y) else { return };
        let now = unsafe { GetMessageTime() } as u32;
        // a click on a line number selects the line (Shift: extends the selection by lines),
        // like VS Code
        let n = match &self.view {
            MainView::File(f) => f.lines.len(),
            _ => 0,
        };
        if x < self.l.main_body.left + self.gutter_w(n) {
            if let Some(f) = self.fv_sel() {
                let last = f.lines.len() - 1;
                let line_end = |l: usize| if l < last { (l + 1, 0) } else { (l, char_len(&f.lines[l])) };
                if shift {
                    let a = f.ed.anchor;
                    let (anchor, cur) = if p.0 >= a.0 { ((a.0, 0), line_end(p.0)) } else { (line_end(a.0), (p.0, 0)) };
                    f.ed.anchor = anchor;
                    f.ed.cur = cur;
                    f.ed.seal = true;
                } else {
                    f.select_line(p.0);
                }
                f.ed.want_vcol = None;
            }
            self.invalidate();
            return;
        }
        if let Some(f) = self.fv_sel() {
            let triple = matches!(f.ed.dbl_at.take(), Some((t, l)) if l == p.0 && now.wrapping_sub(t) <= unsafe { GetDoubleClickTime() });
            if triple && !shift {
                // no drag: a mouse move would shrink the line selection again
                f.select_line(p.0);
                self.invalidate();
                return;
            }
            f.move_to(p, shift);
            f.ed.want_vcol = None;
            f.track_cursor();
        }
        self.drag = Some(Drag::EditSelect);
        self.invalidate();
    }

    pub fn editor_drag(&mut self, x: i32, y: i32) {
        let body = self.l.main_body;
        if y > body.bottom - self.s(4) {
            self.scroll_by(Area::Main, self.line_h());
        } else if y < body.top + self.s(4) {
            self.scroll_by(Area::Main, -self.line_h());
        }
        let Some(p) = self.editor_pos_at(x, y) else { return };
        if let Some(f) = self.fv_sel() {
            f.move_to(p, true);
        }
        self.after_move();
    }

    pub fn editor_dblclick(&mut self, x: i32, y: i32) {
        let Some(p) = self.editor_pos_at(x, y) else { return };
        let now = unsafe { GetMessageTime() } as u32;
        if let Some(f) = self.fv_sel() {
            f.select_word(p);
            f.ed.dbl_at = Some((now, p.0));
            f.track_cursor();
        }
        self.invalidate();
    }

    /// Typed character (WM_CHAR).
    pub fn editor_char(&mut self, unit: u16) {
        let overtype = self.overtype;
        let Some(f) = self.fv() else { return };
        if (0xD800..0xDC00).contains(&unit) {
            f.ed.surrogate = unit;
            return;
        }
        let ch = if (0xDC00..0xE000).contains(&unit) {
            let hi = std::mem::take(&mut f.ed.surrogate);
            match char::decode_utf16([hi, unit]).next() {
                Some(Ok(c)) => c,
                _ => return,
            }
        } else {
            match char::from_u32(unit as u32) {
                Some(c) => c,
                None => return,
            }
        };
        // control characters (Enter, Tab, Backspace, Ctrl+letter) are handled as keys
        if (ch as u32) < 0x20 || ch == '\u{7F}' {
            return;
        }
        let mut buf = [0u8; 4];
        let text = ch.encode_utf8(&mut buf);
        if overtype {
            f.overtype_text(text);
        } else {
            f.type_text(text);
        }
        self.after_edit();
    }

    /// Key presses for the editor; returns true when handled. Ctrl shortcuts the editor
    /// doesn't use fall through to the global ones.
    pub fn editor_key(&mut self, vk: u16, ctrl: bool, shift: bool) -> bool {
        let page = (rh(&self.l.main_body) / self.line_h()).max(2) as usize - 1;
        let cols = self.wrap_cols().filter(|_| self.wrap_map().is_some());
        let hwnd = self.hwnd;
        let Some(f) = self.fv() else { return false };
        let cur = f.ed.cur;
        let last = f.lines.len() - 1;
        let line_len = |f: &FileView, l: usize| char_len(&f.lines[l]);
        let mut edited = false;
        let mut page_scroll = 0;
        match (vk, ctrl) {
            // ---- movement
            (0x25, _) => {
                let p = match f.sel() {
                    Some((a, _)) if !shift && !ctrl => a,
                    _ if ctrl => f.word_left(cur),
                    _ if cur.1 > 0 => (cur.0, cur.1 - 1),
                    _ if cur.0 > 0 => (cur.0 - 1, line_len(f, cur.0 - 1)),
                    _ => cur,
                };
                f.move_to(p, shift);
                f.ed.want_vcol = None;
            }
            (0x27, _) => {
                let p = match f.sel() {
                    Some((_, b)) if !shift && !ctrl => b,
                    _ if ctrl => f.word_right(cur),
                    _ if cur.1 < line_len(f, cur.0) => (cur.0, cur.1 + 1),
                    _ if cur.0 < last => (cur.0 + 1, 0),
                    _ => cur,
                };
                f.move_to(p, shift);
                f.ed.want_vcol = None;
            }
            (0x26, false) => {
                if !shift {
                    f.collapse_for_vmove(true);
                }
                let p = f.vmove(cols, -1);
                f.move_to(p, shift);
            }
            (0x28, false) => {
                if !shift {
                    f.collapse_for_vmove(false);
                }
                let p = f.vmove(cols, 1);
                f.move_to(p, shift);
            }
            // Page Up / Down scroll the view by a page along with the caret
            (0x21, false) => {
                if !shift {
                    f.collapse_for_vmove(true);
                }
                let p = f.vmove(cols, -(page as isize));
                f.move_to(p, shift);
                page_scroll = -1;
            }
            (0x22, false) => {
                if !shift {
                    f.collapse_for_vmove(false);
                }
                let p = f.vmove(cols, page as isize);
                f.move_to(p, shift);
                page_scroll = 1;
            }
            (0x24, _) => {
                let p = if ctrl { (0, 0) } else { f.home_pos(cols) };
                f.move_to(p, shift);
                f.ed.want_vcol = None;
            }
            (0x23, _) => {
                let p = if ctrl { (last, line_len(f, last)) } else { f.end_pos(cols) };
                f.move_to(p, shift);
                f.ed.want_vcol = None;
            }
            // Ctrl+Up / Ctrl+Down scroll without moving the caret
            (0x26, true) | (0x28, true) => {
                let lh = self.line_h();
                self.scroll_by(Area::Main, if vk == 0x26 { -lh } else { lh });
                return true;
            }
            (0x1B, false) => {
                f.move_to(cur, false);
            }
            // ---- editing
            (0x08, _) => {
                f.backspace(ctrl);
                edited = true;
            }
            (0x2E, _) if !shift => {
                f.delete(ctrl);
                edited = true;
            }
            (0x0D, false) => {
                f.newline();
                edited = true;
            }
            // insert line below / above (instead of the global Commit)
            (0x0D, true) => {
                f.newline_beside(shift);
                edited = true;
            }
            (0x09, false) => {
                f.indent(shift);
                edited = true;
            }
            // ---- Ctrl shortcuts
            // the view stays where it is, like VS Code (revealing the caret would jump to the end)
            (0x41, true) if !shift => {
                f.select_all();
                self.invalidate();
                return true;
            }
            (0x5A, true) if !shift => edited = f.undo(),
            (0x59, true) | (0x5A, true) => edited = f.redo(),
            (0x43, true) | (0x2D, true) if !shift => {
                let (t, whole) = (f.copy_text(), f.sel().is_none());
                if win::try_set_clipboard(hwnd, &t) {
                    set_line_clip(whole);
                }
                return true;
            }
            (0x58, true) | (0x2E, false) if vk == 0x58 || shift => {
                // the text is only taken away once it is on the clipboard
                let (t, whole) = (f.copy_text(), f.sel().is_none());
                if !win::try_set_clipboard(hwnd, &t) {
                    return true;
                }
                set_line_clip(whole);
                f.cut();
                edited = true;
            }
            (0x56, true) if !shift => return self.editor_paste(),
            (0x2D, false) if shift => return self.editor_paste(),
            // Insert: overtype mode on / off (VS Code's editor.action.toggleOvertypeInsertMode)
            (0x2D, false) => {
                self.overtype = !self.overtype;
                self.invalidate();
                return true;
            }
            // VS Code's line commands (editlines.rs)
            (0x4B, true) if shift => return self.editor_cmd(Cmd::DeleteLines), // Ctrl+Shift+K
            (0x4C, true) if !shift => return self.editor_cmd(Cmd::ExpandLineSelection), // Ctrl+L
            (0xBF, true) if !shift => return self.editor_cmd(Cmd::CommentLine), // Ctrl+/
            (0xDD, true) if !shift => return self.editor_cmd(Cmd::IndentLines), // Ctrl+]
            (0xDB, true) if !shift => return self.editor_cmd(Cmd::OutdentLines), // Ctrl+[
            (0xDC, true) if shift => return self.editor_cmd(Cmd::JumpToBracket), // Ctrl+Shift+\
            (0x55, true) if !shift => return self.editor_cmd(Cmd::CursorUndo), // Ctrl+U
            _ => {
                // F-keys and Ctrl shortcuts (Ctrl+S, Ctrl+P, ...) go on to the global keys;
                // everything else stays in the editor
                return !(ctrl || (0x70..=0x87).contains(&vk));
            }
        }
        if page_scroll != 0 {
            let lh = self.line_h();
            self.scroll_by(Area::Main, page_scroll * page as i32 * lh);
        }
        if edited {
            self.after_edit();
        } else {
            self.after_move();
        }
        true
    }

    pub fn editor_paste(&mut self) -> bool {
        let Some(raw) = win::get_clipboard(self.hwnd) else { return true };
        let text = raw.replace("\r\n", "\n").replace('\r', "\n");
        let seq = LINE_CLIP.load(std::sync::atomic::Ordering::Relaxed);
        let whole_line = seq != 0 && seq == clipboard_seq();
        let overtype = self.overtype;
        if let Some(f) = self.fv() {
            if whole_line && f.sel().is_none() {
                f.paste_line(&text);
                self.after_edit();
                return true;
            }
            // overtype mode replaces the text after the caret (VS Code's editor.overtypeOnPaste)
            if overtype {
                f.overtype_text(&text);
            } else {
                f.type_text(&text);
            }
            if text.chars().count() == 1 {
                f.ed.seal = true;
            }
        }
        self.after_edit();
        true
    }

    /// Context menu of the editor.
    pub fn editor_menu(&mut self, m: &mut Menu) -> Vec<MenuItem> {
        let MainView::File(f) = &self.view else { return Vec::new() };
        let wrap = m.check_cmd("Word Wrap", self.st.word_wrap, Cmd::ToggleWordWrap);
        let run = m.cmd("Run Selected Text in Active Terminal", Cmd::RunSelectedText);
        // a read-only file (a file with merge conflicts, a file opened from a change): copying,
        // finding and wrapping, like the diff viewer, and a conflicted file's actions
        if !f.ed.editable {
            let has_sel = f.sel().is_some();
            let conflicts = !f.conflicts.is_empty();
            let change = f.change.clone();
            let mut v = vec![
                m.it_if("Copy\tCtrl+C", has_sel, |a| a.copy_readonly_selection()),
                m.it("Select All\tCtrl+A", |a| a.select_all_readonly()),
                MenuItem::Sep,
                m.cmd("Find", Cmd::Find),
                wrap,
                MenuItem::Sep,
                run,
            ];
            if conflicts {
                v.push(MenuItem::Sep);
                v.push(m.cmd("Go to Next Conflict", Cmd::NextChange));
                v.push(m.cmd("Go to Previous Conflict", Cmd::PrevChange));
            }
            if let Some(c) = change {
                v.push(MenuItem::Sep);
                if c.group == crate::git::Group::Merge {
                    let (c1, c2, c3) = (c.clone(), c.clone(), c.clone());
                    v.push(m.it("Accept All Current (Ours)", move |a| a.checkout_side(vec![c1], "--ours")));
                    v.push(m.it("Accept All Incoming (Theirs)", move |a| a.checkout_side(vec![c2], "--theirs")));
                    v.push(m.it("Stage Changes (Mark Resolved)", move |a| a.file_action(vec![c3], 0)));
                    v.push(MenuItem::Sep);
                }
                v.push(m.it("Open File", move |a| a.file_action(vec![c], 3)));
            }
            return v;
        }
        let (has_sel, can_undo, can_redo, dirty) = (f.sel().is_some(), !f.ed.undo.is_empty(), !f.ed.redo.is_empty(), f.ed.dirty());
        let changes = self.qd.current(f) && !self.qd.changes.is_empty();
        vec![
            m.it_if("Undo\tCtrl+Z", can_undo, |a| {
                a.editor_key(0x5A, true, false);
            }),
            m.it_if("Redo\tCtrl+Y", can_redo, |a| {
                a.editor_key(0x59, true, false);
            }),
            MenuItem::Sep,
            m.it("Cut\tCtrl+X", |a| {
                a.editor_key(0x58, true, false);
            }),
            m.it("Copy\tCtrl+C", |a| {
                a.editor_key(0x43, true, false);
            }),
            m.it("Paste\tCtrl+V", |a| {
                a.editor_paste();
            }),
            MenuItem::Sep,
            m.it_if("Delete\tDel", has_sel, |a| {
                a.editor_key(0x2E, false, false);
            }),
            m.it("Select All\tCtrl+A", |a| {
                a.editor_key(0x41, true, false);
            }),
            MenuItem::Sep,
            m.cmd("Find", Cmd::Find),
            m.cmd("Replace", Cmd::Replace),
            wrap,
            MenuItem::Sep,
            run,
            MenuItem::Sep,
            m.cmd_if("Next Change", changes, Cmd::ShowNextChange),
            m.cmd_if("Previous Change", changes, Cmd::ShowPrevChange),
            MenuItem::Sep,
            m.it_if("Save\tCtrl+S", dirty, |a| a.save_active()),
            m.it_if("Revert File", dirty, |a| a.revert_file()),
        ]
    }

    // -------------------------------------------------------------- saving

    pub fn tab_file(&self, i: usize) -> Option<&FileView> {
        match self.tabs.get(i).map(|_| self.tab_view(i)) {
            Some(MainView::File(f)) => Some(f),
            _ => None,
        }
    }

    pub fn tab_file_mut(&mut self, i: usize) -> Option<&mut FileView> {
        if i >= self.tabs.len() {
            return None;
        }
        let v = if i == self.tab_active { &mut self.view } else { &mut self.tabs[i].view };
        match v {
            MainView::File(f) => Some(f),
            _ => None,
        }
    }

    pub fn tab_dirty(&self, i: usize) -> bool {
        self.tab_file(i).map(|f| f.ed.dirty()).unwrap_or(false)
    }

    /// Keys of the tabs with unsaved changes, in every editor group.
    pub fn dirty_tab_keys(&self) -> Vec<String> {
        self.all_tabs().into_iter().filter(|&(g, i)| self.group_tab_dirty(g, i)).map(|(g, i)| self.group_tabs(g)[i].key.clone()).collect()
    }

    /// Saves tab `i`; false (with an error toast) when it failed. Unless `force`, a file
    /// changed on disk since it was loaded is not overwritten (Ctrl+S asks about it), so Save
    /// All and the unsaved-changes dialog never clobber outside edits.
    pub fn save_tab(&mut self, i: usize, force: bool) -> bool {
        let Some(root) = self.folder() else { return false };
        let (trim, final_nl) = (self.st.trim_trailing_ws, self.st.final_newline);
        let Some(f) = self.tab_file_mut(i) else { return true };
        if !f.ed.editable {
            return true;
        }
        if !force && changed_on_disk(&root, f) {
            let name = f.title.clone();
            self.error(format!("'{name}' has been changed on disk since it was opened. Use Ctrl+S to overwrite it."));
            return false;
        }
        // VS Code's save participants (files.trimTrailingWhitespace, files.insertFinalNewline):
        // undoable edits made just before writing
        if trim {
            f.trim_trailing_whitespace();
        }
        if final_nl {
            f.insert_final_newline();
        }
        match write_view(&root, f) {
            Ok(()) => {
                self.refresh();
                self.invalidate();
                true
            }
            Err(e) => {
                self.error(e);
                false
            }
        }
    }

    /// Ctrl+S: saves the active file. When the file changed on disk since it was loaded,
    /// asks before overwriting it.
    pub fn save_active(&mut self) {
        let Some(root) = self.folder() else { return };
        let MainView::File(f) = &self.view else { return };
        // like VS Code, a file without changes isn't written again
        if !f.ed.dirty() {
            return;
        }
        if changed_on_disk(&root, f) {
            let name = f.title.clone();
            self.confirm(
                &format!("'{name}' has been changed on disk since it was opened."),
                "Saving overwrites the changes made outside DevDeck.",
                &["Overwrite"],
                |a, _| {
                    let i = a.tab_active;
                    a.save_tab(i, true);
                },
            );
            return;
        }
        let i = self.tab_active;
        self.save_tab(i, false);
    }

    /// "File: Save All": the tabs of every editor group.
    pub fn save_all(&mut self) {
        for (g, i) in self.all_tabs() {
            if self.group_tab_dirty(g, i) && !self.with_group(g, |a| a.save_tab(i, false)) {
                return;
            }
        }
    }

    /// Discards the active file's changes and reloads it from disk.
    pub fn revert_file(&mut self) {
        let Some(root) = self.folder() else { return };
        let Some(f) = self.fv() else { return };
        if f.change.is_some() {
            return;
        }
        // read now, not on a thread: typing before a background reload arrived would drop it
        // and leave the edits looking saved
        let mut view = crate::explorer::load_text(&root, &f.path);
        if let MainView::File(new) = &mut view {
            if new.ed.editable && !new.lines.is_empty() {
                // the caret stays where it was
                let clamp = |p: Pos| {
                    let l = p.0.min(new.lines.len() - 1);
                    (l, p.1.min(char_len(&new.lines[l])))
                };
                new.ed.cur = clamp(f.ed.cur);
                new.ed.anchor = clamp(f.ed.anchor);
            }
        }
        // a load of this tab still running is older than this
        self.view_gen += 1;
        self.mark_tab_gen(self.view_gen);
        self.view = view;
        self.reveal_caret();
        self.invalidate();
    }

    /// Runs `then` once the tabs in `keys` have no unsaved changes: asks to save them
    /// (Save / Save All, Don't Save, Cancel). Cancel or a failed save leaves things as they are.
    pub fn confirm_unsaved(&mut self, keys: Vec<String>, then: impl FnOnce(&mut App) + 'static) {
        if keys.is_empty() {
            then(self);
            return;
        }
        let (message, save) = if keys.len() == 1 {
            let name = match self.find_tab(&keys[0]).map(|(g, i)| self.group_view(g, i)) {
                Some(MainView::File(f)) => f.title.clone(),
                _ => String::new(),
            };
            (format!("Do you want to save the changes you made to {name}?"), "Save")
        } else {
            (format!("Do you want to save the changes to the following {} files?", keys.len()), "Save All")
        };
        let detail = if keys.len() == 1 {
            "Your changes will be lost if you don't save them.".to_string()
        } else {
            let names: Vec<String> = keys.iter().filter_map(|k| k.strip_prefix("file:")).map(|p| short_name(p).to_string()).collect();
            format!("{}\n\nYour changes will be lost if you don't save them.", names.join("\n"))
        };
        self.confirm(&message, &detail, &[save, "Don't Save"], move |a, choice| {
            for k in &keys {
                // the tab may be in another editor group
                let Some((g, i)) = a.find_tab(k) else { continue };
                if choice == 0 {
                    if !a.with_group(g, |a| a.save_tab(i, false)) {
                        return;
                    }
                } else if let MainView::File(f) = a.group_view_mut(g, i) {
                    f.mark_clean();
                }
            }
            then(a);
        });
    }

    // -------------------------------------------------------------- painting

    /// Paints an editable file: line numbers, current line, selection, text and caret.
    pub fn paint_editor(&mut self, g: &Gfx) {
        self.qd_update();
        let body = self.l.main_body;
        let lh = self.line_h();
        let scroll = self.scroll[Area::Main as usize];
        let mw = self.fonts.mono_w.max(1);
        let focused = self.editor_focused();
        let MainView::File(f) = &self.view else { return };
        let count = f.lines.len();
        let num_w = self.gutter_w(count);
        let x0 = self.text_x0(count);
        let top = body.top + self.s(4);
        let clip = rect(body.left + num_w, body.top, body.right - self.s(12), body.bottom);
        let sel = f.sel();
        let cur = f.ed.cur;
        let sel_bg = if focused { blend_colorref(self.t.editor, self.t.accent, 0.35) } else { blend_colorref(self.t.editor, self.t.fg, 0.12) };
        let line_bg = blend_colorref(self.t.editor, self.t.fg, 0.05);
        // chars scrolled out on the left are skipped
        let skip = (self.hscroll / mw).max(0) as usize;
        let visible = (rw(&clip) / mw + 2).max(0) as usize;
        // word wrap: each line paints as its visual rows, each row's text starting at the left
        let m = self.wrap_map();
        let cols = if m.is_some() { self.wrap_cols() } else { None };
        let text_left = x0 + self.hscroll;
        let first = crate::wrap::row_at(m, (scroll / lh).max(0) as usize).0;
        let mut caret = None;
        // the bracket next to the caret and its match get a box (VS Code's editor.matchBrackets)
        let brackets = f.bracket_pair();
        let bracket_c = blend_colorref(self.t.editor, self.t.fg, 0.45);
        for li in first..count {
            let y0 = top + crate::wrap::vrow(m, li) as i32 * lh - scroll;
            if y0 >= body.bottom {
                break;
            }
            let line = &f.lines[li];
            let segs = f.segs(li, cols);
            let nseg = segs.len();
            if sel.is_none() && li == cur.0 {
                g.fill(&rect(body.left, y0, body.right - self.s(12), y0 + nseg as i32 * lh), line_bg);
            }
            let no_color = if li == cur.0 { self.t.fg } else { self.t.line_no };
            g.text_in(&rect(body.left, y0, body.left + num_w - self.s(8), y0 + lh), &(li + 1).to_string(), self.fonts.mono, no_color, DT_LINE | DT_RIGHT);
            // the rows in view, and the cells they show (not the ones scrolled out above or to
            // the left: a huge one-line file would allocate all of them on every paint)
            let last_vis = (((body.bottom - y0) / lh).max(0) as usize).min(nseg - 1);
            let first_vis = (((body.top - y0) / lh).max(0) as usize).min(last_vis);
            let (cells_v0, walk) = if cols.is_some() {
                let g0 = segs[first_vis];
                (g0.vs, (g0.s, g0.vs, g0.b))
            } else {
                (skip, (0, 0, 0))
            };
            let (cells, start) = display_range(line, walk, cells_v0, if cols.is_some() { segs[last_vis].ve } else { skip + visible });
            // the selection's visual columns on this line, worked out once, not per row; the
            // line break of a selected line shows as one extra cell
            let sel_cols = sel.filter(|(a, b)| li >= a.0 && li <= b.0).map(|(a, b)| {
                let c0 = if li == a.0 { vcol(line, a.1) } else { 0 };
                let c1 = if li == b.0 {
                    vcol(line, b.1)
                } else if cols.is_some() {
                    segs[nseg - 1].ve + 1
                } else {
                    vcol(line, char_len(line)) + 1
                };
                (c0 as i32, c1 as i32)
            });
            let caret_seg = (li == cur.0).then(|| crate::wrap::seg_of(&segs, cur.1));
            for (k, sg) in segs.iter().enumerate().take(last_vis + 1).skip(first_vis) {
                let y = y0 + k as i32 * lh;
                if y + lh <= body.top {
                    continue;
                }
                // a row's own x origin and clip, so ranges past its ends are cut off; a
                // continuation row starts at the line's indentation
                let (x0, clip, from) = if cols.is_some() {
                    let left = text_left + sg.x as i32 * mw;
                    let right = if k + 1 == nseg { clip.right } else { (left + (sg.ve - sg.vs) as i32 * mw).min(clip.right) };
                    (left - sg.vs as i32 * mw, rect(left, y, right, y + lh), (sg.s, sg.vs, sg.b))
                } else {
                    (x0, rect(clip.left, y, clip.right, y + lh), start)
                };
                self.paint_find_row(g, li, line, y, x0, &clip, false, from);
                if let Some((c0, c1)) = sel_cols {
                    let r = rect((x0 + c0 * mw).max(clip.left), y, (x0 + c1 * mw).min(clip.right), y + lh);
                    if r.right > r.left {
                        g.fill(&r, sel_bg);
                    }
                }
                self.paint_find_row(g, li, line, y, x0, &clip, true, from);
                for p in brackets.iter().flat_map(|(a, b)| [a, b]).filter(|p| p.0 == li && crate::wrap::seg_of(&segs, p.1) == k) {
                    let bx = x0 + vcol(line, p.1) as i32 * mw;
                    if bx >= clip.left && bx < clip.right {
                        g.frame(&rect(bx, y, bx + mw, y + lh), bracket_c);
                    }
                }
                let (from_v, to_v) = if cols.is_some() { (sg.vs, sg.ve) } else { (skip, skip + visible) };
                let (a, b) = (from_v - cells_v0, (to_v - cells_v0).min(cells.len()));
                if a < b {
                    g.text_cells(x0 + from_v as i32 * mw, y + self.s(1), &cells[a..b], mw, self.fonts.mono, self.t.fg, &clip);
                }
                if let Some(l) = self.link.filter(|l| l.at == crate::link::At::Editor && l.line == li) {
                    g.hline((x0 + vcol(line, l.s) as i32 * mw).max(clip.left), (x0 + vcol(line, l.e) as i32 * mw).min(clip.right), y + lh - 2, self.t.fg);
                }
                if focused && caret_seg == Some(k) {
                    // overtype mode: a block over the char after the caret (its cells)
                    let next = line.chars().nth(cur.1);
                    let cells = match next {
                        Some(_) => (vcol(line, cur.1 + 1) - vcol(line, cur.1)).max(1),
                        None => 1,
                    };
                    caret = Some((x0 + vcol(line, cur.1) as i32 * mw, y, clip, next.filter(|c| *c != '\t'), cells as i32));
                }
            }
        }
        if let Some((x, y, c, ch, cells)) = caret {
            if x >= c.left - 1 && x < c.right.max(c.left + 1) {
                if self.overtype {
                    let r = rect(x, y, (x + cells * mw).min(c.right), y + lh);
                    g.fill(&r, self.t.fg_strong);
                    if let Some(ch) = ch {
                        g.text_cells(x, y + self.s(1), &[ch], cells * mw, self.fonts.mono, self.t.editor, &r);
                    }
                } else {
                    g.fill(&rect(x, y, x + self.s(2).max(2), y + lh), self.t.fg_strong);
                }
            }
        }
        self.qd_paint_gutter(g);
        self.hits.push((rect(body.left, body.top, body.right - self.s(12), body.bottom), Hit::EditorText));
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn view(text: &str) -> FileView {
        let lines: Vec<String> = text.split('\n').map(|s| s.to_string()).collect();
        let ed = EditState::new(&lines, Enc::Utf8, false, true);
        FileView { title: "t".into(), path: "t".into(), lines, conflicts: Vec::new(), change: None, mtime: None, ed, nav: None }
    }

    fn text(f: &FileView) -> String {
        f.lines.join("\n")
    }

    /// A read-only view of a file with merge conflicts, as the Source Control view opens it.
    fn conflict_view(text: &str) -> FileView {
        let mut f = view(text);
        f.ed.editable = false;
        let refs: Vec<&str> = f.lines.iter().map(|s| s.as_str()).collect();
        f.conflicts = crate::diff::parse_conflicts(&refs);
        f
    }

    #[test]
    fn conflict_rows_map_to_lines() {
        let f = conflict_view("a\n<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> b\nc\n<<<<<<< HEAD\nx\n=======\ny\n>>>>>>> b");
        assert_eq!(f.conflicts.len(), 2);
        // the action row of each conflict comes before its first line
        assert_eq!(f.row_kind(0), Some((false, 0)));
        assert_eq!(f.row_kind(1), Some((true, 1)));
        assert_eq!(f.row_kind(2), Some((false, 1)));
        assert_eq!(f.row_kind(7), Some((false, 6)));
        assert_eq!(f.row_kind(8), Some((true, 7)));
        assert_eq!(f.row_kind(9), Some((false, 7)));
        assert_eq!(f.row_kind(13), Some((false, 11)));
        assert_eq!(f.row_kind(14), None);
        for li in 0..f.lines.len() {
            assert_eq!(f.row_kind(f.row_of_line(li)), Some((false, li)));
        }
        // without conflicts rows are lines
        let p = view("a\nb");
        assert_eq!((p.row_of_line(1), p.row_kind(1), p.row_kind(2)), (1, Some((false, 1)), None));
    }

    #[test]
    fn readonly_selection_survives_a_reload_of_the_same_text() {
        let t = "a\n<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> b";
        let mut old = conflict_view(t);
        old.select_line(2);
        old.nav = Some(1);
        assert_eq!(old.selected_text().as_deref(), Some("ours\n"));
        let mut new = conflict_view(t);
        new.keep_readonly_state(&old);
        assert_eq!((new.sel(), new.nav), (old.sel(), Some(1)));
        // other text: the selection would cover other lines
        let mut other = conflict_view("a\nb");
        other.keep_readonly_state(&old);
        assert_eq!((other.sel(), other.nav), (None, None));
        // an editable view keeps its caret through `reload_from` instead
        let mut ed = view(t);
        ed.keep_readonly_state(&old);
        assert_eq!(ed.sel(), None);
    }

    #[test]
    fn replace_and_range_across_lines() {
        let mut lines: Vec<String> = vec!["héllo".into(), "big".into(), "world".into()];
        assert_eq!(text_range(&lines, (0, 2), (2, 1)), "llo\nbig\nw");
        assert_eq!(range_len(&lines, (0, 2), (2, 1)), 9);
        let end = replace(&mut lines, (0, 2), (2, 1), "X\nY");
        assert_eq!(lines, ["héX", "Yorld"]);
        assert_eq!(end, (1, 1));
        let end = replace(&mut lines, (1, 0), (1, 0), "");
        assert_eq!(end, (1, 0));
    }

    #[test]
    fn typing_coalesces_into_one_undo_step() {
        let mut f = view("ab");
        f.move_to((0, 1), false);
        for c in ["x", "y", "z"] {
            f.type_text(c);
        }
        assert_eq!(text(&f), "axyzb");
        assert!(f.ed.dirty());
        f.undo();
        assert_eq!(text(&f), "ab");
        assert_eq!(f.ed.cur, (0, 1));
        assert!(!f.ed.dirty());
        f.redo();
        assert_eq!(text(&f), "axyzb");
        assert_eq!(f.ed.cur, (0, 4));
    }

    #[test]
    fn overtype_replaces_the_chars_after_the_caret() {
        let mut f = view("abcd\nx");
        f.move_to((0, 1), false);
        for c in ["X", "Y"] {
            f.overtype_text(c);
        }
        assert_eq!(text(&f), "aXYd\nx");
        assert_eq!(f.ed.cur, (0, 3));
        // past the end of the line it inserts
        f.overtype_text("Z");
        f.overtype_text("W");
        assert_eq!(text(&f), "aXYZW\nx");
        // the typing is one undo step that brings the old text back
        f.undo();
        assert_eq!(text(&f), "abcd\nx");
        assert_eq!(f.ed.cur, (0, 1));
        f.redo();
        assert_eq!(text(&f), "aXYZW\nx");
        // pasted text replaces as many chars, up to the end of the line
        f.move_to((0, 0), false);
        f.overtype_text("12");
        assert_eq!(text(&f), "12YZW\nx");
        f.move_to((0, 4), false);
        f.overtype_text("345");
        assert_eq!(text(&f), "12YZ345\nx");
        // a selection or several lines are inserted as usual
        f.move_to((0, 0), false);
        f.move_to((0, 2), true);
        f.overtype_text("q");
        assert_eq!(text(&f), "qYZ345\nx");
        f.move_to((0, 0), false);
        f.overtype_text("a\nb");
        assert_eq!(text(&f), "a\nbqYZ345\nx");
    }

    #[test]
    fn backspace_delete_and_join_lines() {
        let mut f = view("one\ntwo");
        f.move_to((1, 0), false);
        f.backspace(false);
        assert_eq!(text(&f), "onetwo");
        assert_eq!(f.ed.cur, (0, 3));
        f.delete(false);
        assert_eq!(text(&f), "onewo");
        f.move_to((0, 5), false);
        f.backspace(true);
        assert_eq!(text(&f), "");
        f.undo();
        f.undo();
        f.undo();
        assert_eq!(text(&f), "one\ntwo");
    }

    #[test]
    fn newline_keeps_indentation_and_selection_is_replaced() {
        let mut f = view("    let x = 1;");
        f.move_to((0, 14), false);
        f.newline();
        assert_eq!(text(&f), "    let x = 1;\n    ");
        assert_eq!(f.ed.cur, (1, 4));
        f.move_to((0, 8), false);
        f.move_to((0, 9), true);
        f.type_text("y");
        assert_eq!(f.lines[0], "    let y = 1;");
    }

    #[test]
    fn ctrl_enter_inserts_line_below_or_above() {
        let mut f = view("  foo(bar)\nx");
        f.move_to((0, 6), false);
        f.newline_beside(false);
        assert_eq!(text(&f), "  foo(bar)\n  \nx");
        assert_eq!(f.ed.cur, (1, 2));
        f.undo();
        assert_eq!(text(&f), "  foo(bar)\nx");
        assert_eq!(f.ed.cur, (0, 6));
        f.newline_beside(true);
        assert_eq!(text(&f), "  \n  foo(bar)\nx");
        assert_eq!(f.ed.cur, (0, 2));
        f.undo();
        assert_eq!(text(&f), "  foo(bar)\nx");
    }

    #[test]
    fn whole_line_paste_and_line_select() {
        let mut f = view("a\nbc");
        f.move_to((1, 1), false);
        f.paste_line("a\n");
        assert_eq!(text(&f), "a\na\nbc");
        assert_eq!(f.ed.cur, (2, 1));
        f.undo();
        assert_eq!(text(&f), "a\nbc");
        f.select_line(0);
        assert_eq!(f.selected_text().as_deref(), Some("a\n"));
        f.select_line(1);
        assert_eq!(f.selected_text().as_deref(), Some("bc"));
    }

    #[test]
    fn indent_and_outdent_lines() {
        let mut f = view("a\n  b\nc");
        f.move_to((0, 0), false);
        f.move_to((1, 1), true);
        f.indent(false);
        assert_eq!(text(&f), "  a\n    b\nc");
        f.indent(true);
        assert_eq!(text(&f), "a\n  b\nc");
        // single caret: spaces up to the next stop
        f.move_to((2, 1), false);
        f.indent(false);
        assert_eq!(f.lines[2], "c ");
    }

    #[test]
    fn indent_and_outdent_to_tab_stops() {
        let mut f = view("      x\ny");
        f.ed.indent = "    ".into();
        f.move_to((0, 0), false);
        f.move_to((1, 1), true);
        f.indent(true);
        // to the previous stop; a line without indentation stays
        assert_eq!(text(&f), "    x\ny");
        f.undo();
        f.indent(false);
        assert_eq!(text(&f), "        x\n    y");
        // the selection keeps its text
        assert_eq!((f.ed.anchor, f.ed.cur), ((0, 0), (1, 5)));
        // a mixed indentation goes to the previous stop in the file's unit
        let mut f = view("  \tx");
        f.ed.indent = "    ".into();
        f.move_to((0, 4), false);
        f.indent(true);
        assert_eq!(text(&f), "x");
        assert_eq!(f.ed.cur, (0, 1));
        let mut f = view("    x\n\ty");
        f.ed.indent = "\t".into();
        f.select_all();
        f.indent(false);
        assert_eq!(text(&f), "\t\tx\n\t\ty");
        f.indent(true);
        f.indent(true);
        assert_eq!(text(&f), "x\ny");
        // empty lines are indented only when the selection covers one line
        let mut f = view("a\n\nb");
        f.ed.indent = "    ".into();
        f.select_all();
        f.indent(false);
        assert_eq!(text(&f), "    a\n\n    b");
        let mut f = view("a\n\nb");
        f.ed.indent = "    ".into();
        f.move_to((1, 0), false);
        f.move_to((2, 0), true);
        f.indent(false);
        assert_eq!(text(&f), "a\n    \nb");
    }

    #[test]
    fn word_delete_whitespace_runs() {
        // two or more spaces before the caret go alone, a single one with the word
        let mut f = view("foo   ");
        f.move_to((0, 6), false);
        f.backspace(true);
        assert_eq!(text(&f), "foo");
        let mut f = view("foo \tbar");
        f.move_to((0, 5), false);
        f.backspace(true);
        assert_eq!(text(&f), "foobar");
        let mut f = view("foo bar ");
        f.move_to((0, 8), false);
        f.backspace(true);
        assert_eq!(text(&f), "foo ");
        // spaces after the caret go alone
        let mut f = view("foo   bar");
        f.move_to((0, 3), false);
        f.delete(true);
        assert_eq!(text(&f), "foobar");
        let mut f = view("foo bar");
        f.move_to((0, 3), false);
        f.delete(true);
        assert_eq!(text(&f), "foobar");
        f.delete(true);
        assert_eq!(text(&f), "foo");
    }

    #[test]
    fn up_down_start_from_the_selection_ends() {
        let mut f = view("abc\ndef\nghi");
        f.move_to((0, 1), false);
        f.move_to((1, 2), true);
        f.collapse_for_vmove(false);
        assert_eq!(f.vmove(None, 1), (2, 2));
        // a selection made backwards: Up still starts from its start
        f.move_to((2, 1), false);
        f.move_to((1, 2), true);
        f.collapse_for_vmove(true);
        assert_eq!(f.sel(), None);
        assert_eq!(f.vmove(None, -1), (0, 2));
    }

    #[test]
    fn find_scope_follows_edits() {
        let mut f = view("a\nbcd\ne");
        f.ed.find_scope = Some(((1, 1), (1, 3)));
        // a line inserted above moves it down, undo / redo move it back and forth
        f.move_to((0, 0), false);
        f.type_text("\n");
        assert_eq!(f.ed.find_scope, Some(((2, 1), (2, 3))));
        f.undo();
        assert_eq!(f.ed.find_scope, Some(((1, 1), (1, 3))));
        f.redo();
        assert_eq!(f.ed.find_scope, Some(((2, 1), (2, 3))));
        // typing inside or at its end grows it, before it moves it
        f.move_to((2, 3), false);
        f.type_text("x");
        assert_eq!(f.ed.find_scope, Some(((2, 1), (2, 4))));
        f.move_to((2, 0), false);
        f.type_text("y");
        assert_eq!(f.ed.find_scope, Some(((2, 2), (2, 5))));
        // deleting text across its start keeps the rest
        f.move_to((2, 0), false);
        f.move_to((2, 3), true);
        f.backspace(false);
        assert_eq!(f.ed.find_scope, Some(((2, 0), (2, 2))));
        assert_eq!(shift_range(((0, 2), (1, 1)), (0, 0), (1, 0), (0, 0)), ((0, 0), (0, 1)));
    }

    #[test]
    fn word_moves_and_cut_line() {
        let f = view("foo.bar  baz");
        assert_eq!(f.word_right((0, 0)), (0, 3));
        // a single separator between words is skipped, like VS Code
        assert_eq!(f.word_right((0, 3)), (0, 7));
        assert_eq!(f.word_right((0, 7)), (0, 12));
        assert_eq!(f.word_left((0, 12)), (0, 9));
        let f = view("a.b.c");
        let mut p = (0, 5);
        let mut stops = Vec::new();
        while p != (0, 0) {
            p = f.word_left(p);
            stops.push(p.1);
        }
        assert_eq!(stops, [4, 2, 0]);
        // runs of separators are words of their own; the separator set is VS Code's
        let f = view("x == €foo_1 ->y");
        assert_eq!(f.word_right((0, 1)), (0, 4));
        assert_eq!(f.word_right((0, 4)), (0, 11));
        assert_eq!(f.word_left((0, 11)), (0, 5));
        assert_eq!(f.word_right((0, 11)), (0, 14));
        assert_eq!(f.word_left((0, 15)), (0, 14));
        // across line ends: to the first / last word of the next / previous line
        let f = view("ab\n  cd ef");
        assert_eq!(f.word_right((0, 2)), (1, 4));
        assert_eq!(f.word_left((1, 0)), (0, 0));
        let mut f = view("a\nb\nc");
        f.move_to((1, 0), false);
        assert_eq!(f.copy_text(), "b\r\n");
        f.cut();
        assert_eq!(text(&f), "a\nc");
    }

    #[test]
    fn word_deletes_follow_vs_code() {
        // Ctrl+Backspace stops at every word (a separator alone too)
        let mut f = view("a.b.c");
        f.move_to((0, 5), false);
        f.backspace(true);
        assert_eq!(text(&f), "a.b.");
        f.backspace(true);
        assert_eq!(text(&f), "a.b");
        // Ctrl+Delete at a line end: the line break and the indentation after it
        let mut f = view("x\n    y z");
        f.move_to((0, 1), false);
        f.delete(true);
        assert_eq!(text(&f), "xy z");
        f.delete(true);
        assert_eq!(text(&f), "x z");
        let mut f = view("€foo bar");
        f.select_word((0, 2));
        assert_eq!(f.selected_text().as_deref(), Some("€foo"));
    }

    #[test]
    fn home_and_end_go_by_wrapped_row_first() {
        // rows "    aaaa ", "    bbbb ", "    cc" with the continuation rows indented
        let mut f = view("    aaaa bbbb cc");
        let cols = Some(10);
        let segs = f.segs(0, cols);
        assert_eq!(segs.iter().map(|g| (g.s, g.x)).collect::<Vec<_>>(), [(0, 0), (9, 4), (14, 4)]);
        f.move_to((0, 11), false);
        assert_eq!(f.home_pos(cols), (0, 9));
        f.move_to((0, 9), false);
        assert_eq!(f.home_pos(cols), (0, 4));
        f.move_to((0, 4), false);
        assert_eq!(f.home_pos(cols), (0, 0));
        f.move_to((0, 10), false);
        assert_eq!(f.end_pos(cols), (0, 13));
        f.move_to((0, 13), false);
        assert_eq!(f.end_pos(cols), (0, 16));
        assert_eq!(f.end_pos(None), (0, 16));
        // Up / Down keep the screen column, past the indentation of continuation rows
        f.move_to((0, 10), false);
        assert_eq!(f.vmove(cols, -1), (0, 5));
        f.ed.want_vcol = None;
        f.move_to((0, 5), false);
        assert_eq!(f.vmove(cols, 1), (0, 10));
    }

    #[test]
    fn reload_is_an_undo_step_and_stays_clean() {
        let mut f = view("a\nb\nc\nd");
        f.move_to((3, 1), false);
        let mut new = view("a\nB\nB2\nc\nd");
        new.mtime = Some(std::time::SystemTime::UNIX_EPOCH);
        assert!(f.reload_from(&mut new));
        assert_eq!(text(&f), "a\nB\nB2\nc\nd");
        assert!(!f.ed.dirty());
        // the caret stays on its text
        assert_eq!(f.ed.cur, (4, 1));
        assert_eq!(f.mtime, new.mtime);
        f.undo();
        assert_eq!(text(&f), "a\nb\nc\nd");
        assert!(f.ed.dirty());
        // a dirty view is never reloaded
        assert!(!f.reload_from(&mut view("x")));
        for (old, new) in [("a\nb", "a\nb\nc"), ("a\nb\nc", "a\nb"), ("a\nb", "x\na\nb"), ("a\nb\nc", "b\nc"), ("a", "b"), ("a\nb", "a\nb")] {
            let mut f = view(old);
            assert!(f.reload_from(&mut view(new)));
            assert_eq!(text(&f), new);
            f.undo();
            assert_eq!(text(&f), old);
        }
        assert_eq!(diff_lines(&["x".into()], &["x".into()]), None);
    }

    #[test]
    fn line_ending_change_is_undoable() {
        let mut f = view("a\nb");
        f.set_eol(true);
        assert!(f.ed.crlf && f.ed.dirty());
        f.undo();
        assert!(!f.ed.crlf && !f.ed.dirty());
        f.redo();
        assert!(f.ed.crlf);
        assert_eq!(encode(&f.lines, f.ed.enc, f.ed.crlf), b"a\r\nb");
    }

    #[test]
    fn display_range_skips_the_cells_before_it() {
        assert_eq!(display_range("a\tbc", (0, 0, 0), 2, 6).0, [' ', ' ', 'b', 'c']);
        assert_eq!(display_range("a\tbc", (0, 0, 0), 2, 6).1, (1, 1, 1));
        assert_eq!(display_range("abcdef", (2, 2, 2), 3, 5), (vec!['d', 'e'], (3, 3, 3)));
        assert_eq!(display_range("ab", (0, 0, 0), 5, 9).0, Vec::<char>::new());
        let long = "é".repeat(100_000);
        let (cells, at) = display_range(&long, (0, 0, 0), 99_990, 100_005);
        assert_eq!((cells.len(), at), (10, (99_990, 99_990, 199_980)));
        assert_eq!(col_at_vcol_from("ab\tc", (2, 2, 2), 7), 3);
    }

    #[test]
    fn columns_with_tabs() {
        assert_eq!(vcol("\tab", 1), 4);
        assert_eq!(vcol("a\tb", 2), 4);
        assert_eq!(col_at_vcol("\tab", 2), 0); // nearer the tab's start
        assert_eq!(col_at_vcol("\tab", 3 * 2), 1); // nearer its end
        assert_eq!(col_at_vcol("\tab", 4 * 2), 1);
        assert_eq!(col_at_vcol("ab", 3), 2); // right half of 'b'
        assert_eq!(col_at_vcol("ab", 99), 2);
        assert_eq!(display_chars("a\tb", 99), ['a', ' ', ' ', ' ', 'b']);
        // cut off at the visible cells, tabs still expanded from the line start
        assert_eq!(display_chars("a\tbcd", 5), ['a', ' ', ' ', ' ', 'b']);
        assert_eq!(display_chars("\t\tx", 2), [' ', ' ', ' ', ' ']);
        assert_eq!(display_chars(&"x".repeat(1 << 20), 10).len(), 10);
    }

    #[test]
    fn encodings_round_trip() {
        for (bytes, enc, crlf) in [
            (b"a\r\nb\r\n".to_vec(), Enc::Utf8, true),
            ([&[0xEF, 0xBB, 0xBF][..], "x\ny".as_bytes()].concat(), Enc::Utf8Bom, false),
            (vec![0xFF, 0xFE, b'h', 0, b'\n', 0, b'i', 0], Enc::Utf16Le, false),
            (vec![0xFE, 0xFF, 0, b'h', 0, b'i'], Enc::Utf16Be, false),
        ] {
            let (t, e, ok) = decode(&bytes).unwrap();
            assert!(ok);
            assert_eq!(e, enc);
            let lines: Vec<String> = t.split('\n').map(|l| l.trim_end_matches('\r').to_string()).collect();
            assert_eq!(encode(&lines, e, t.contains("\r\n")), bytes);
            assert_eq!(t.contains("\r\n"), crlf);
        }
        assert!(!decode(b"caf\xE9 au lait").unwrap().2);
        assert!(decode(&[b'a', 0, b'b']).is_none());
    }
}
