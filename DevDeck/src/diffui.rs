//! Diff viewer extras: word level (inner) changes, Ignore Trim Whitespace, collapsed unchanged
//! regions that open with a click, and the change marks on the scroll bar (overview ruler).

use crate::app::{App, DiffView, MainView};
use crate::diff::{self, DLine, LK};
use crate::win::{rect, rh, Gfx};

impl DiffView {
    /// The line paired with the changed line of `row`: in a side-by-side diff the other side
    /// of the row, inline the deleted / added line at the same position of its block.
    fn partner(&self, row: usize, kind: LK) -> Option<&DLine> {
        let r = self.rows.get(row)?;
        if !self.inline {
            return self.side_line(row, if kind == LK::Del { 1 } else { 0 });
        }
        // inline, a block's rows are its deleted lines and then its added ones
        let b = self.blocks.get(r.block?)?;
        let dels = b.lines.partition_point(|&(hi, li)| self.fd.hunks[hi].lines[li].kind == LK::Del);
        let adds = b.lines.len() - dels;
        let k = row.checked_sub(b.first_row)?;
        let other = if kind == LK::Del { (k < adds).then(|| b.first_row + dels + k)? } else { (k >= dels && k - dels < dels).then(|| b.first_row + k - dels)? };
        self.side_line(other, 0)
    }

    /// The changed parts (char ranges) of the line on `side` of `row`: the words that differ
    /// from its partner, or the whole line when it has none.
    pub fn inner_changes(&self, row: usize, side: u8) -> diff::Spans {
        let Some(l) = self.side_line(row, side) else { return Vec::new() };
        if !matches!(l.kind, LK::Add | LK::Del) {
            return Vec::new();
        }
        let text = l.text.trim_end_matches('\r');
        match self.partner(row, l.kind) {
            None => vec![(0, text.chars().count())],
            Some(p) => {
                let other = p.text.trim_end_matches('\r');
                if l.kind == LK::Del {
                    diff::inner_ranges(text, other).0
                } else {
                    diff::inner_ranges(other, text).1
                }
            }
        }
    }
}

impl App {
    /// Lays out a diff that finished loading for tab `ti`: hides whitespace changes (Ignore
    /// Trim Whitespace), keeps the regions shown before when the diff is unchanged, and builds
    /// its rows.
    pub fn prepare_diff_view(&self, ti: usize, mut view: MainView) -> MainView {
        let MainView::Diff(n) = &mut view else { return view };
        if self.st.ignore_trim_ws {
            diff::ignore_trim_ws(&mut n.fd);
            n.ws = true;
        }
        let old = if ti == self.tab_active { &self.view } else { &self.tabs[ti].view };
        if let MainView::Diff(o) = old {
            if o.path == n.path && o.kind == n.kind && o.ws == n.ws && o.fd == n.fd {
                n.unfolded = o.unfolded.clone();
            }
        }
        let (inline, compact) = (self.st.inline_diff, self.st.compact_diff);
        let (rows, blocks) = diff::build_rows_folded(&n.fd, inline, compact.then_some(&n.unfolded));
        n.rows = rows;
        n.blocks = blocks;
        n.inline = inline;
        n.compact = compact;
        view
    }

    /// Brings the active diff in line with the layout settings (inline, collapsed regions,
    /// Ignore Trim Whitespace), e.g. after it was shown in the background.
    pub fn sync_diff_layout(&mut self) {
        let ws = self.st.ignore_trim_ws;
        let MainView::Diff(d) = &mut self.view else { return };
        if d.ws && !ws {
            // the lines made unchanged can't be told apart again: load the diff again
            self.reload_view();
            return;
        }
        let mut rebuild = d.inline != self.st.inline_diff || d.compact != self.st.compact_diff;
        if ws && !d.ws {
            diff::ignore_trim_ws(&mut d.fd);
            d.ws = true;
            d.unfolded.clear();
            rebuild = true;
        }
        if rebuild {
            self.rebuild_rows();
            self.clamp_scroll(crate::app::Area::Main);
        }
    }

    /// Diff: Toggle Ignore Trim Whitespace (VS Code's `toggle.diff.ignoreTrimWhitespace`).
    /// While whitespace changes are hidden the shown blocks aren't git's, so Stage / Unstage /
    /// Revert Block and Selected Lines are turned off rather than building patches from them.
    pub fn toggle_ignore_ws(&mut self) {
        self.st.ignore_trim_ws = !self.st.ignore_trim_ws;
        self.st.save();
        self.sync_diff_layout();
        self.invalidate();
    }

    /// Shows the unchanged lines hidden behind separator row `row`.
    pub fn diff_unfold(&mut self, row: usize) {
        let MainView::Diff(d) = &mut self.view else { return };
        let Some(r) = d.rows.get(row) else { return };
        let (Some(hi), Some((mut a, _))) = (r.sep, r.fold) else { return };
        // regions are known by their first line (the context shown before the fold included)
        let lines = &d.fd.hunks[hi].lines;
        while a > 0 && lines[a - 1].kind == LK::Ctx {
            a -= 1;
        }
        d.unfolded.insert((hi, a));
        self.rebuild_rows();
        self.invalidate();
    }

    /// Marks of the changes on the main scroll bar: a diff's deleted (left lane) and added
    /// lines (right lane), like VS Code's diff overview ruler, the conflicts of a file with merge
    /// conflicts, or the change markers of the file in the editor.
    pub fn paint_change_marks(&self, g: &Gfx, track: windows_sys::Win32::Foundation::RECT, content: i32) {
        if content <= 0 {
            return;
        }
        let lh = self.line_h() as i64;
        let view = rh(&track) as i64;
        let wm = self.wrap_map();
        let y_of = |row: usize| track.top + ((crate::wrap::vrow(wm, row) as i64 * lh) * view / content as i64) as i32;
        let min_h = self.s(2).max(2);
        let mid = track.right - self.s(5);
        let mut last = (i32::MIN, i32::MIN);
        let mut mark = |r0: usize, r1: usize, left: i32, right: i32, color: u32| {
            let (y0, y1) = (y_of(r0), y_of(r1));
            if (y0, left) == last {
                return;
            }
            last = (y0, left);
            g.fill(&rect(left, y0, right, y1.max(y0 + min_h)), color);
        };
        match &self.view {
            MainView::Diff(d) => {
                for b in &d.blocks {
                    let dels = b.lines.partition_point(|&(hi, li)| d.fd.hunks[hi].lines[li].kind == LK::Del);
                    let adds = b.lines.len() - dels;
                    let n = if d.inline { b.lines.len() } else { dels.max(adds) };
                    let end = b.first_row + n.max(1);
                    if dels > 0 {
                        mark(b.first_row, end, track.right - self.s(10), mid, self.t.del_gutter);
                    }
                    if adds > 0 {
                        mark(b.first_row, end, mid, track.right, self.t.ins_gutter);
                    }
                }
            }
            // a file with merge conflicts: each conflict's current change (left lane) and
            // incoming change (right lane), in the colors of their blocks
            MainView::File(f) if !f.conflicts.is_empty() => {
                for c in &f.conflicts {
                    let start = f.row_of_line(c.start) - 1;
                    mark(start, f.row_of_line(c.base.unwrap_or(c.mid)), track.right - self.s(10), mid, self.t.merge_current_header);
                    mark(f.row_of_line(c.mid), f.row_of_line(c.end) + 1, mid, track.right, self.t.merge_incoming_header);
                }
            }
            MainView::File(f) if f.ed.editable && self.qd.current(f) => {
                for c in self.qd.changes.iter() {
                    let color = self.qd_color(c);
                    mark(c.b0, c.b1.max(c.b0 + 1), mid, track.right, color);
                }
            }
            _ => {}
        }
    }
}
