//! Word wrap of file views and diffs: a line longer than the view continues on the next
//! visual rows, cut after spaces and punctuation like VS Code's default wrapping.
//!
//! Views keep working in their own rows (lines, diff rows); `WrapMap` gives the first visual
//! row of each, so painting, hit testing and scrolling convert with a lookup or a binary
//! search. The map is built once per text version and width, with a fast path for lines that
//! fit; the rows of a line are only split when painted.

use std::sync::Arc;

use crate::app::*;
use crate::editor::{col_at_vcol_from, TAB};

/// Narrowest wrap width, in columns.
const MIN_COLS: usize = 8;

/// A row may end after the chars of class 1, or before the ones of class 2 (VS Code's ASCII
/// break sets " \t})]?|/&.,;" and "([{+"); a match is cheaper than searching the sets for every
/// char, which counts on lines of megabytes.
fn brk(ch: char) -> u8 {
    match ch {
        ' ' | '\t' | '}' | ')' | ']' | '?' | '|' | '/' | '&' | '.' | ',' | ';' => 1,
        '(' | '[' | '{' | '+' => 2,
        _ => 0,
    }
}

/// One visual row of a line: chars `s..e`, visual columns `vs..ve` (tabs expanded from the
/// line start), shown from screen column `x` of the text area (the wrapped indentation of a
/// continuation row; 0 on the first row). `b` is the byte offset of char `s`, so a row deep in
/// a huge line is reached without walking the chars before it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Seg {
    pub s: usize,
    pub e: usize,
    pub vs: usize,
    pub ve: usize,
    pub x: usize,
    pub b: usize,
}

/// The line fits on one row (no tab, no more bytes than columns).
fn fits(line: &str, cols: usize) -> bool {
    line.len() <= cols && !line.as_bytes().contains(&b'\t')
}

/// The visual rows of `line` wrapped at `cols` columns (one row when `cols` is None), each
/// starting at the left edge (diffs).
pub fn segments(line: &str, cols: Option<usize>) -> Vec<Seg> {
    wrap_line(line, cols, false)
}

/// The visual rows of a file view's line: like VS Code's default `editor.wrappingIndent:
/// same`, the continuation rows start at the line's indentation.
pub fn segments_indented(line: &str, cols: Option<usize>) -> Vec<Seg> {
    wrap_line(line, cols, true)
}

/// Indentation of the continuation rows of `line` (VS Code's computeWrappedTextIndentLength):
/// the visual width of its leading whitespace; none for a blank line, or when not even a wide
/// char would fit after it.
fn wrap_indent(line: &str, cols: usize) -> usize {
    let mut v = 0;
    for ch in line.chars() {
        match ch {
            ' ' => v += 1,
            '\t' => v += TAB - v % TAB,
            _ => return if v + 2 > cols { 0 } else { v },
        }
    }
    0
}

fn wrap_line(line: &str, cols: Option<usize>, indented: bool) -> Vec<Seg> {
    let Some(cols) = cols.map(|c| c.max(MIN_COLS)) else {
        return vec![Seg { s: 0, e: usize::MAX >> 1, vs: 0, ve: usize::MAX >> 1, x: 0, b: 0 }];
    };
    if fits(line, cols) {
        let n = line.chars().count();
        return vec![Seg { s: 0, e: n, vs: 0, ve: n, x: 0, b: 0 }];
    }
    let ind = if indented { wrap_indent(line, cols) } else { 0 };
    let mut out = Vec::new();
    let (mut start, mut start_v, mut start_b) = (0usize, 0usize, 0usize);
    // the first row has all the columns, the others what the indentation leaves
    let mut width = cols;
    // where the next row may start: (char column, visual column, byte)
    let mut cand: Option<(usize, usize, usize)> = None;
    let (mut i, mut v) = (0usize, 0usize);
    for (at, ch) in line.char_indices() {
        let w = if ch == '\t' { TAB - v % TAB } else { 1 };
        let kind = brk(ch);
        if i > start && kind == 2 {
            cand = Some((i, v, at));
        }
        while i > start && v + w - start_v > width {
            let (bc, bv, bb) = match cand {
                Some(c) if c.0 > start => c,
                // a word longer than the row is cut
                _ => (i, v, at),
            };
            let x = if out.is_empty() { 0 } else { ind };
            out.push(Seg { s: start, e: bc, vs: start_v, ve: bv, x, b: start_b });
            (start, start_v, start_b) = (bc, bv, bb);
            cand = None;
            width = cols - ind;
        }
        v += w;
        i += 1;
        if kind == 1 {
            cand = Some((i, v, at + ch.len_utf8()));
        }
    }
    let x = if out.is_empty() { 0 } else { ind };
    out.push(Seg { s: start, e: i, vs: start_v, ve: v, x, b: start_b });
    out
}

/// Number of visual rows of `line`.
pub fn row_count(line: &str, cols: usize) -> usize {
    if fits(line, cols.max(MIN_COLS)) {
        1
    } else {
        segments(line, Some(cols)).len()
    }
}

/// The row of `segs` that shows char column `c` (a column where a row starts belongs to it).
pub fn seg_of(segs: &[Seg], c: usize) -> usize {
    segs.partition_point(|g| g.s <= c).saturating_sub(1)
}

/// Char column in row `k` of `line` at screen column `want2` (in half columns) from the left
/// of the text; a row other than the last ends before its last char (its end is the next
/// row's start), and a point in a continuation row's indentation goes to the row's start.
pub fn col_in_seg(line: &str, segs: &[Seg], k: usize, want2: usize) -> usize {
    let g = segs[k];
    let c = col_at_vcol_from(line, (g.s, g.vs, g.b), g.vs * 2 + want2.saturating_sub(g.x * 2));
    let last = k + 1 == segs.len();
    c.clamp(g.s, if last || g.e == g.s { g.e } else { g.e - 1 })
}

/// Lines longer than this (in bytes) keep their rows in a `SegCache`: splitting a line of
/// megabytes on every paint, caret move and key would make typing in it slow.
const CACHE_MIN: usize = 4096;
/// Long lines whose rows are kept (the caret's and the ones in view).
const CACHE_LEN: usize = 8;

/// The rows of a file view's long lines for one text version and width. It lives in the view,
/// so its memory goes with it.
#[derive(Default)]
pub struct SegCache(std::cell::RefCell<Vec<SegEntry>>);

/// (line, text version, columns, rows) of a long line.
type SegEntry = (usize, u64, usize, Arc<[Seg]>);

impl SegCache {
    /// The rows of line `li` (text `line` at text version `version`), from the cache when the
    /// line is long.
    pub fn get(&self, li: usize, version: u64, line: &str, cols: Option<usize>) -> Arc<[Seg]> {
        let Some(c) = cols.filter(|_| line.len() >= CACHE_MIN) else { return segments_indented(line, cols).into() };
        let mut v = self.0.borrow_mut();
        if let Some(e) = v.iter().find(|e| e.0 == li && e.1 == version && e.2 == c) {
            return e.3.clone();
        }
        let segs: Arc<[Seg]> = segments_indented(line, Some(c)).into();
        // rows of another text version or width are never asked for again
        v.retain(|e| e.1 == version && e.2 == c);
        if v.len() >= CACHE_LEN {
            v.remove(0);
        }
        v.push((li, version, c, segs.clone()));
        segs
    }

    /// Number of visual rows of line `li`, without splitting a line that fits.
    pub fn rows(&self, li: usize, version: u64, line: &str, cols: usize) -> usize {
        if fits(line, cols.max(MIN_COLS)) {
            1
        } else {
            self.get(li, version, line, Some(cols)).len()
        }
    }
}

impl FileView {
    /// The visual rows of line `li` (one row without word wrap).
    pub fn segs(&self, li: usize, cols: Option<usize>) -> Arc<[Seg]> {
        self.ed.segs.get(li, self.ed.version, &self.lines[li], cols)
    }

    /// The row of line `li`: a conflict's action row comes before its first line, so conflict
    /// j's action row is row start + j and the lines after it move down by one row each.
    pub fn row_of_line(&self, li: usize) -> usize {
        li + self.conflicts.partition_point(|c| c.start <= li)
    }

    /// What row `k` shows: (true, conflict start) for a conflict's action row, (false, line)
    /// for a line, None past the last line. Only the conflicts are searched, so big files
    /// stay cheap.
    pub fn row_kind(&self, k: usize) -> Option<(bool, usize)> {
        // conflicts whose action row is at or before row k
        let (mut a, mut hi) = (0, self.conflicts.len());
        while a < hi {
            let m = (a + hi) / 2;
            if self.conflicts[m].start + m <= k {
                a = m + 1;
            } else {
                hi = m;
            }
        }
        if a > 0 && self.conflicts[a - 1].start + a - 1 == k {
            return Some((true, self.conflicts[a - 1].start));
        }
        let li = k - a;
        (li < self.lines.len()).then_some((false, li))
    }
}

/// First visual row of each row of the active view, for one text version and width.
pub struct WrapMap {
    key: (u64, u64, usize, usize),
    /// First visual row of row `r`; one more entry holds the total.
    pub starts: Vec<u32>,
}

/// First visual row of row `r`.
pub fn vrow(m: Option<&WrapMap>, r: usize) -> usize {
    match m {
        Some(m) => m.starts[r.min(m.starts.len() - 1)] as usize,
        None => r,
    }
}

/// The row at visual row `v` and the visual row within it.
pub fn row_at(m: Option<&WrapMap>, v: usize) -> (usize, usize) {
    match m {
        Some(m) => {
            let r = m.starts.partition_point(|&s| s as usize <= v).saturating_sub(1).min(m.starts.len().saturating_sub(2));
            (r, v - m.starts[r] as usize)
        }
        None => (v, 0),
    }
}

/// Visual rows of the view with `rows` rows.
pub fn vtotal(m: Option<&WrapMap>, rows: usize) -> usize {
    m.map_or(rows, |m| *m.starts.last().unwrap() as usize)
}

impl App {
    /// Word wrap is on and the active view is a file or a diff.
    pub fn wrapping(&self) -> bool {
        self.st.word_wrap && matches!(self.view, MainView::File(_) | MainView::Diff(_))
    }

    /// Width of the line number column of a diff.
    pub fn diff_num_w(&self, d: &DiffView) -> i32 {
        let digits = d.fd.hunks.iter().map(|h| (h.old_start + h.old_len).max(h.new_start + h.new_len)).max().unwrap_or(1).to_string().len() as i32;
        digits.max(3) * self.fonts.mono_w + self.s(14)
    }

    /// Columns of a visual row of the active view (one side of a side-by-side diff); None
    /// without word wrap.
    pub fn wrap_cols(&self) -> Option<usize> {
        if !self.wrapping() {
            return None;
        }
        let body = self.l.main_body;
        let mw = self.fonts.mono_w.max(1);
        let px = match &self.view {
            MainView::File(f) => rw_(&body) - self.gutter_w(f.lines.len()) - self.s(4) - self.s(14),
            MainView::Diff(d) => {
                let width = rw_(&body) - self.s(12);
                let num_w = self.diff_num_w(d);
                (if self.st.inline_diff { width - num_w * 2 } else { width / 2 - num_w }) - mw - self.s(10)
            }
            _ => return None,
        };
        Some(((px / mw).max(0) as usize).max(MIN_COLS))
    }

    fn wrap_key(&self) -> Option<(u64, u64, usize, usize)> {
        let cols = self.wrap_cols()?;
        Some(match &self.view {
            MainView::File(f) => (f.ed.uid.0, f.ed.version, cols, f.lines.len() + f.conflicts.len()),
            MainView::Diff(d) => (d.uid.0, self.st.inline_diff as u64, cols, d.rows.len()),
            _ => return None,
        })
    }

    /// The visual rows of the active view, when word wrap applies and they are up to date.
    pub fn wrap_map(&self) -> Option<&WrapMap> {
        let key = self.wrap_key()?;
        self.wrap.as_ref().filter(|w| w.key == key)
    }

    /// Builds the visual rows of the active view when its text or width changed.
    pub fn wrap_update(&mut self) {
        let Some(key) = self.wrap_key() else { return };
        if self.wrap.as_ref().is_some_and(|w| w.key == key) {
            return;
        }
        let cols = key.2;
        let mut starts: Vec<u32> = Vec::with_capacity(key.3 + 1);
        let mut v = 0u32;
        let mut push = |n: usize| {
            starts.push(v);
            v = v.saturating_add(n as u32);
        };
        match &self.view {
            MainView::File(f) => {
                // a conflict's action row comes before its first line
                let mut c = 0;
                for (li, l) in f.lines.iter().enumerate() {
                    while c < f.conflicts.len() && f.conflicts[c].start == li {
                        push(1);
                        c += 1;
                    }
                    push(f.ed.segs.rows(li, f.ed.version, l, cols));
                }
            }
            MainView::Diff(d) => {
                let inline = self.st.inline_diff;
                let n = |id: Option<crate::diff::LineId>| id.map_or(1, |(hi, li)| row_count(d.fd.hunks[hi].lines[li].text.trim_end_matches('\r'), cols));
                for r in &d.rows {
                    push(if r.sep.is_some() {
                        1
                    } else if inline {
                        n(r.left)
                    } else {
                        n(r.left).max(n(r.right))
                    });
                }
            }
            _ => return,
        }
        starts.push(v);
        self.wrap = Some(WrapMap { key, starts });
    }

    /// View: Toggle Word Wrap (Alt+Z, the context menus): the row at the top stays there.
    pub fn toggle_word_wrap(&mut self) {
        self.wrap_update();
        let lh = self.line_h().max(1);
        let (row, _) = row_at(self.wrap_map(), (self.scroll[Area::Main as usize] / lh).max(0) as usize);
        self.st.word_wrap = !self.st.word_wrap;
        self.st.save();
        self.hscroll = 0;
        // Up / Down's remembered column counts from the start of a visual row with wrap
        if let MainView::File(f) = &mut self.view {
            f.ed.want_vcol = None;
        }
        self.wrap_update();
        self.scroll[Area::Main as usize] = vrow(self.wrap_map(), row) as i32 * lh;
        self.clamp_scroll(Area::Main);
        if self.editable_view() {
            self.reveal_caret();
        }
        self.invalidate();
    }

    /// Scrolls the main view so visual row `v` is in view.
    pub fn reveal_vrow(&mut self, v: usize) {
        let lh = self.line_h();
        let top = v as i32 * lh;
        let view = crate::win::rh(&self.l.main_body) - self.s(4);
        let s = self.scroll[Area::Main as usize];
        if top < s {
            self.scroll[Area::Main as usize] = top;
        } else if top + lh > s + view {
            self.scroll[Area::Main as usize] = top + lh - view;
        }
        self.clamp_scroll(Area::Main);
    }
}

fn rw_(r: &windows_sys::Win32::Foundation::RECT) -> i32 {
    crate::win::rw(r)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(line: &str, cols: usize) -> Vec<String> {
        let chars: Vec<char> = line.chars().collect();
        segments(line, Some(cols)).iter().map(|g| chars[g.s..g.e].iter().collect()).collect()
    }

    #[test]
    fn wraps_after_spaces_and_cuts_long_words() {
        assert_eq!(rows("short", 10), ["short"]);
        assert_eq!(rows("the quick brown fox jumps", 10), ["the quick ", "brown fox ", "jumps"]);
        assert_eq!(rows("abcdefghijklmnopqrst", 8), ["abcdefgh", "ijklmnop", "qrst"]);
        assert_eq!(rows("call(a, b) + other(c)", 12), ["call(a, b) ", "+ other(c)"]);
        assert_eq!(rows("foo.bar.baz.qux", 9), ["foo.bar.", "baz.qux"]);
        // tabs count to the next stop from the line start
        let s = segments("\t\tabcdefgh", Some(10));
        assert_eq!(s[0], Seg { s: 0, e: 2, vs: 0, ve: 8, x: 0, b: 0 });
        assert_eq!(s.len(), 2);
        assert_eq!(row_count("x".repeat(100).as_str(), 10), 10);
        assert_eq!(row_count("", 10), 1);
        // no column is lost or repeated
        let line = "let value = compute(alpha, beta) + another_long_identifier_name * 3; // done";
        for cols in 8..40 {
            let s = segments(line, Some(cols));
            assert_eq!(s[0].s, 0);
            assert_eq!(s.last().unwrap().e, line.chars().count());
            assert!(s.windows(2).all(|w| w[0].e == w[1].s && w[0].e > w[0].s));
            assert!(s.iter().all(|g| g.ve - g.vs <= cols));
        }
    }

    #[test]
    fn rows_map_and_caret_columns() {
        let m = WrapMap { key: (0, 0, 0, 3), starts: vec![0, 1, 4, 5] };
        assert_eq!(vrow(Some(&m), 2), 4);
        assert_eq!(row_at(Some(&m), 0), (0, 0));
        assert_eq!(row_at(Some(&m), 3), (1, 2));
        assert_eq!(row_at(Some(&m), 4), (2, 0));
        assert_eq!(row_at(Some(&m), 9), (2, 5));
        assert_eq!(vtotal(Some(&m), 3), 5);
        assert_eq!(row_at(None, 7), (7, 0));
        let line = "aaaa bbbb cccc";
        let segs = segments(line, Some(8));
        assert_eq!(segs.len(), 3);
        assert_eq!(seg_of(&segs, 4), 0);
        assert_eq!(seg_of(&segs, 5), 1);
        assert_eq!(seg_of(&segs, 14), 2);
        // past a row's end: before its last char (the next row starts at its end)
        assert_eq!(col_in_seg(line, &segs, 0, 40), 4);
        assert_eq!(col_in_seg(line, &segs, 2, 40), 14);
        assert_eq!(col_in_seg(line, &segs, 1, 2), 6);
    }

    #[test]
    fn continuation_rows_keep_the_indentation() {
        let line = "\tfoo bar baz qux";
        let segs = segments_indented(line, Some(12));
        let chars: Vec<char> = line.chars().collect();
        let rows: Vec<String> = segs.iter().map(|g| chars[g.s..g.e].iter().collect()).collect();
        assert_eq!(rows, ["\tfoo bar ", "baz qux"]);
        assert_eq!((segs[0].x, segs[1].x), (0, 4));
        // a continuation row is as wide as the indentation leaves
        assert!(segs.iter().all(|g| g.x + g.ve - g.vs <= 12));
        assert_eq!(segs[1].b, line.find("baz").unwrap());
        // clicks: the indentation goes to the row's start, then columns count after it
        assert_eq!(col_in_seg(line, &segs, 1, 2), 9);
        assert_eq!(col_in_seg(line, &segs, 1, 4 * 2 + 3), 11);
        // diffs don't indent; a blank line or one too indented neither
        assert!(segments(line, Some(12)).iter().all(|g| g.x == 0));
        assert!(segments_indented(&format!("{}x", " ".repeat(20)), Some(12)).iter().all(|g| g.x == 0));
        let s = segments_indented("  é€ab cd ef gh ij", Some(8));
        assert!(s.windows(2).all(|w| w[0].e == w[1].s));
        let line = "  é€ab cd ef gh ij";
        assert!(s.iter().all(|g| line[g.b..].chars().count() == line.chars().count() - g.s));
    }

    #[test]
    fn long_lines_keep_their_rows() {
        let c = SegCache::default();
        let line = "word ".repeat(2000);
        let a = c.get(3, 1, &line, Some(80));
        let b = c.get(3, 1, &line, Some(80));
        assert!(Arc::ptr_eq(&a, &b));
        assert_eq!(c.rows(3, 1, &line, 80), a.len());
        // another text version is split again, and the old rows go
        let d = c.get(3, 2, &line, Some(80));
        assert!(!Arc::ptr_eq(&a, &d));
        assert_eq!(c.0.borrow().len(), 1);
        // short lines are not kept
        c.get(0, 2, "short", Some(80));
        assert_eq!(c.0.borrow().len(), 1);
    }
}
