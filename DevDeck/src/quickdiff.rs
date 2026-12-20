//! Quick diff of the file editor (VS Code's SCM gutter decorations, "dirty diff"): markers next
//! to the line numbers for the lines added, changed or deleted compared with the file's version
//! in the index, with Stage Change / Revert Change and Show Next / Previous Change (Alt+F5).
//!
//! The index version is read once when a file opens and again after each status refresh (the
//! file watcher's), on a thread; the markers are worked out in-process when the text changed,
//! the next time the editor paints. Nothing runs while idle, and only the open file's index
//! version is kept.

use std::sync::{Arc, Mutex};

use crate::app::{App, Cmd, FileView, MainView};
use crate::diff::Region;
use crate::editor::{char_len, Enc, Pos};
use crate::git::{self, GitError};
use crate::ui::Menu;
use crate::win::{rect, Gfx, MenuItem};

/// Past this many changed lines the part between the first and the last change is one change
/// (the search keeps (D + 1)² positions, about 1 MB here).
const MAX_D: usize = 500;

/// The index version of a file read on a thread: (view id, its lines and encoding).
type Fetched = (u64, Option<(Vec<String>, Enc)>);

#[derive(Default)]
pub struct QuickDiff {
    /// The file view (`EditState::uid`) the index version belongs to.
    uid: u64,
    /// The file's lines in the index (with the working tree's line endings and filters
    /// applied, like the editor's text), each without its '\n'; None when the file isn't in
    /// the index or isn't text.
    base: Option<Vec<String>>,
    enc: Enc,
    /// The index may have changed (a status refresh): read it again.
    pub stale: bool,
    /// Where the reading thread leaves its result.
    slot: Arc<Mutex<Option<Fetched>>>,
    /// Changes with every index version read.
    gen: u64,
    /// (view id, text version, index version) `changes` are for.
    ver: (u64, u64, u64),
    /// Changes of the editor's lines (`b0..b1`) against the index version's (`a0..a1`).
    pub changes: Vec<Region>,
}

impl QuickDiff {
    /// The markers belong to file view `f`.
    pub fn current(&self, f: &FileView) -> bool {
        self.ver.0 == f.ed.uid.0 && self.base.is_some()
    }
}

fn strip_cr(s: &str) -> &str {
    s.strip_suffix('\r').unwrap_or(s)
}

/// The changes of `lines` (the editor's) against `base` (the index version's).
pub fn changes(base: &[String], lines: &[String]) -> Vec<Region> {
    crate::diff::myers(base.len(), lines.len(), |i, j| strip_cr(&base[i]) == lines[j], MAX_D)
}

/// The edit that puts lines `r.b0..r.b1` of `lines` back to `old` (the index version's lines
/// `r.a0..r.a1`): the range to replace and its new text.
pub fn revert_edit(lines: &[String], old: &[&str], r: Region) -> (Pos, Pos, String) {
    let n = lines.len();
    let eol = |l: usize| (l, char_len(&lines[l]));
    if r.b1 < n {
        // whole lines, up to the start of line b1
        ((r.b0, 0), (r.b1, 0), old.iter().map(|l| format!("{l}\n")).collect())
    } else if r.b0 < r.b1 {
        // the change reaches the end of the file
        match (old.is_empty(), r.b0) {
            (true, 0) => ((0, 0), eol(n - 1), String::new()),
            (true, b0) => (eol(b0 - 1), eol(n - 1), String::new()),
            (false, b0) => ((b0, 0), eol(n - 1), old.join("\n")),
        }
    } else {
        // lines deleted at the end of the file
        (eol(n - 1), eol(n - 1), format!("\n{}", old.join("\n")))
    }
}

/// The index version's text with change `r` staged: its lines `r.a0..r.a1` replaced by the
/// editor's lines `r.b0..r.b1` (with CRLF line breaks when `crlf`).
pub fn staged_text(base: &[String], lines: &[String], r: Region, crlf: bool) -> String {
    let mut out = String::new();
    let mut first = true;
    // the index version's last line gets a line break when lines are added after it
    let mut after_last = false;
    let mut push = |s: &str, cr: bool, last: bool| {
        if !first {
            if crlf && after_last && !out.ends_with('\r') {
                out.push('\r');
            }
            out.push('\n');
        }
        first = false;
        out.push_str(s);
        if cr {
            out.push('\r');
        }
        after_last = last;
    };
    for (i, l) in base[..r.a0].iter().enumerate() {
        push(l, false, i + 1 == base.len());
    }
    for (j, l) in lines[r.b0..r.b1].iter().enumerate() {
        push(l, crlf && r.b0 + j + 1 < lines.len(), false);
    }
    for (i, l) in base[r.a1..].iter().enumerate() {
        push(l, false, r.a1 + i + 1 == base.len());
    }
    out
}

impl App {
    /// Takes in an index version that was read, starts reading it when the editor shows
    /// another file or the index may have changed, and works out the markers when the text
    /// changed since. Called when the editor paints and before acting on a change.
    pub fn qd_update(&mut self) {
        let fetched = self.qd.slot.lock().ok().and_then(|mut s| s.take());
        if let Some((uid, base)) = fetched {
            if uid == self.qd.uid {
                match base {
                    Some((b, enc)) => {
                        self.qd.base = Some(b);
                        self.qd.enc = enc;
                    }
                    None => {
                        self.qd.base = None;
                        self.qd.changes.clear();
                    }
                }
                self.qd.gen += 1;
            }
        }
        let Some(root) = self.root() else { return };
        let MainView::File(f) = &self.view else { return };
        if !f.ed.editable || f.change.is_some() {
            return;
        }
        let uid = f.ed.uid.0;
        if uid != self.qd.uid || self.qd.stale {
            if uid != self.qd.uid {
                self.qd.uid = uid;
                self.qd.base = None;
                self.qd.changes.clear();
            }
            self.qd.stale = false;
            // the file as a path of the repository (which may be in a parent folder or a subfolder)
            let path = self.pmap.to_repo(&f.path).unwrap_or_default();
            let (slot, hwnd) = (self.qd.slot.clone(), self.hwnd as isize);
            std::thread::spawn(move || {
                // with the working tree's filters (line endings, LFS...), like the editor's text
                let o = git::run(&root, &["cat-file", "--filters", &format!(":{path}")], None, true);
                let base = if o.ok() { crate::editor::decode(&o.stdout).filter(|d| d.2).map(|(t, enc, _)| (t.split('\n').map(String::from).collect(), enc)) } else { None };
                if let Ok(mut s) = slot.lock() {
                    *s = Some((uid, base));
                }
                crate::app::post(hwnd);
            });
        }
        let key = (uid, f.ed.version, self.qd.gen);
        if let Some(base) = &self.qd.base {
            if key != self.qd.ver {
                self.qd.changes = changes(base, &f.lines);
                self.qd.ver = key;
            }
        }
    }

    /// Marker color: VS Code's `editorGutter.addedBackground`, `modifiedBackground` and
    /// `deletedBackground`.
    pub fn qd_color(&self, c: &Region) -> u32 {
        if c.b1 == c.b0 {
            self.t.del_gutter
        } else if c.a1 == c.a0 {
            self.t.ins_gutter
        } else {
            self.t.accent
        }
    }

    /// The markers in the editor's gutter, right of the line numbers: a bar for added and
    /// changed lines, a triangle where lines were deleted.
    pub fn qd_paint_gutter(&self, g: &Gfx) {
        let MainView::File(f) = &self.view else { return };
        if !self.qd.current(f) {
            return;
        }
        let body = self.l.main_body;
        let lh = self.line_h();
        let top = body.top + self.s(4) - self.scroll[crate::app::Area::Main as usize];
        let m = self.wrap_map();
        let x = body.left + self.gutter_w(f.lines.len()) - self.s(6);
        let w = self.s(3).max(2);
        for c in &self.qd.changes {
            let y0 = top + crate::wrap::vrow(m, c.b0) as i32 * lh;
            if y0 > body.bottom + lh {
                break;
            }
            let y1 = top + crate::wrap::vrow(m, c.b1) as i32 * lh;
            if y1.max(y0) + lh < body.top {
                continue;
            }
            let color = self.qd_color(c);
            if c.b1 > c.b0 {
                g.fill(&rect(x, y0, x + w, y1), color);
            } else {
                // a triangle pointing right, on the line break where the lines were
                let h = self.s(4).max(3);
                for j in -h..=h {
                    let wd = (h - j.abs()) * 3 / 2;
                    if wd > 0 {
                        g.fill(&rect(x, y0 + j, x + wd, y0 + j + 1), color);
                    }
                }
            }
        }
    }

    /// The change whose marker is at (x, y), if the click is on the markers.
    fn qd_change_at(&mut self, x: i32, y: i32) -> Option<Region> {
        self.qd_update();
        let MainView::File(f) = &self.view else { return None };
        if !self.qd.current(f) {
            return None;
        }
        let body = self.l.main_body;
        let gx = body.left + self.gutter_w(f.lines.len());
        if x < gx - self.s(10) || x > gx + self.s(2) {
            return None;
        }
        let lh = self.line_h().max(1);
        let v = ((y - body.top - self.s(4) + self.scroll[crate::app::Area::Main as usize]).max(0) / lh) as usize;
        let (line, _) = crate::wrap::row_at(self.wrap_map(), v);
        // a deletion's marker sits on the line break between two lines
        self.qd.changes.iter().find(|c| (c.b0 <= line && line < c.b1) || (c.b0 == c.b1 && (c.b0 == line || c.b0 == line + 1))).copied()
    }

    /// A click in the editor: on a change marker it opens the change's menu (true).
    pub fn qd_click(&mut self, x: i32, y: i32) -> bool {
        let Some(c) = self.qd_change_at(x, y) else { return false };
        self.qd_menu(c, x, y);
        true
    }

    /// The menu of a change, VS Code's quick diff peek actions.
    fn qd_menu(&mut self, c: Region, x: i32, y: i32) {
        let mut m = Menu::new();
        let n = self.qd.changes.len();
        let items = vec![
            m.it("Stage Change", move |a| a.qd_stage(c)),
            m.it("Revert Change", move |a| a.qd_revert(c)),
            MenuItem::Sep,
            m.cmd_if("Show Next Change", n > 1, Cmd::ShowNextChange),
            m.cmd_if("Show Previous Change", n > 1, Cmd::ShowPrevChange),
        ];
        self.show_menu(x, y, items, m);
    }

    /// Show Next / Previous Change (Alt+F5 / Shift+Alt+F5, VS Code's
    /// `editor.action.dirtydiff.next` / `previous`): moves the caret to the next change after
    /// it (wrapping around) and opens that change's menu.
    pub fn qd_show_change(&mut self, dir: i32) {
        self.qd_update();
        let MainView::File(f) = &mut self.view else { return };
        if !f.ed.editable || !self.qd.current(f) || self.qd.changes.is_empty() {
            return;
        }
        let last = f.lines.len() - 1;
        let line = |c: &Region| c.b0.min(last);
        let cur = f.ed.cur.0;
        let ch = &self.qd.changes;
        let c = if dir > 0 { ch.iter().find(|c| line(c) > cur).unwrap_or(&ch[0]) } else { ch.iter().rev().find(|c| line(c) < cur).unwrap_or(&ch[ch.len() - 1]) };
        let c = *c;
        f.move_to((line(&c), 0), false);
        f.ed.want_vcol = None;
        let n = f.lines.len();
        self.reveal_caret();
        self.invalidate();
        let lh = self.line_h();
        let body = self.l.main_body;
        let y = body.top + self.s(4) + crate::wrap::vrow(self.wrap_map(), line(&c)) as i32 * lh - self.scroll[crate::app::Area::Main as usize] + lh;
        let x = body.left + self.gutter_w(n);
        self.qd_menu(c, x, y.clamp(body.top, body.bottom));
    }

    /// Revert Change: puts the change's lines back as they are in the index, in the editor
    /// (one undo step, like VS Code; the file is saved as usual).
    pub fn qd_revert(&mut self, c: Region) {
        self.qd_update();
        if !self.qd.changes.contains(&c) {
            return;
        }
        let Some(base) = &self.qd.base else { return };
        let old: Vec<&str> = base[c.a0..c.a1].iter().map(|l| strip_cr(l)).collect();
        let MainView::File(f) = &mut self.view else { return };
        if !f.ed.editable {
            return;
        }
        let (a, b, text) = revert_edit(&f.lines, &old, c);
        f.edit_range(a, b, &text);
        f.move_to((c.b0.min(f.lines.len() - 1), 0), false);
        if let Some(t) = self.tabs.get_mut(self.tab_active) {
            t.preview = false;
        }
        self.reveal_caret();
        self.invalidate();
    }

    /// Stage Change: writes the index version with this change applied to the index (what VS
    /// Code's `git.stageChange` does: the editor's text of the change is staged, saved or
    /// not), through `git hash-object` and `git update-index`, keeping the file's mode.
    pub fn qd_stage(&mut self, c: Region) {
        self.qd_update();
        if !self.qd.changes.contains(&c) {
            return;
        }
        let Some(base) = &self.qd.base else { return };
        let MainView::File(f) = &self.view else { return };
        let text = staged_text(base, &f.lines, c, f.ed.crlf);
        let bytes = crate::editor::encode_text(&text, self.qd.enc);
        // git runs in the repository's root: its path, not the open folder's (see `repos.rs`)
        let Some(path) = self.pmap.to_repo(&f.path) else { return };
        self.op(
            "Stage Change",
            move |root| {
                let ls = git::exec(root, &["--literal-pathspecs", "ls-files", "-s", "--", &path])?;
                let mode = ls.split_whitespace().next().filter(|m| m.starts_with("100")).ok_or_else(|| GitError::new(format!("'{path}' is not a regular file in the index.")))?.to_string();
                let path_arg = format!("--path={path}");
                let sha = git::exec_input(root, &["hash-object", "-w", "--stdin", &path_arg], Some(&bytes))?;
                git::exec(root, &["update-index", "--cacheinfo", &mode, sha.trim(), &path])
            },
            None,
            None,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &[&str]) -> Vec<String> {
        s.iter().map(|x| x.to_string()).collect()
    }

    /// Applies `revert_edit` to `lines` the way the editor does.
    fn reverted(base: &[&str], lines: &[&str]) -> Vec<String> {
        let (b, mut l) = (v(base), v(lines));
        while let Some(c) = changes(&b, &l).first().copied() {
            let old: Vec<&str> = b[c.a0..c.a1].iter().map(|s| s.as_str()).collect();
            let (a, e, t) = revert_edit(&l, &old, c);
            crate::editor::replace(&mut l, a, e, &t);
        }
        l
    }

    #[test]
    fn markers_of_added_changed_and_deleted_lines() {
        let base = v(&["a\r", "b\r", "c\r", "d\r", ""]);
        let lines = v(&["a", "B", "c", "x", "d", ""]);
        assert_eq!(changes(&base, &lines), vec![Region { a0: 1, a1: 2, b0: 1, b1: 2 }, Region { a0: 3, a1: 3, b0: 3, b1: 4 }]);
        let lines = v(&["a", "d", ""]);
        assert_eq!(changes(&base, &lines), vec![Region { a0: 1, a1: 3, b0: 1, b1: 1 }]);
    }

    #[test]
    fn revert_puts_the_lines_back() {
        for (base, lines) in [
            (&["a", "b", "c", ""][..], &["a", "B", "c", ""][..]),
            (&["a", "b", "c", ""][..], &["a", "c", ""][..]),
            (&["a", "b", "c", ""][..], &["a", "b", "x", "y", "c", ""][..]),
            (&["a", "b"][..], &["a"][..]),
            (&["a"][..], &["a", "b"][..]),
            (&["a", "x", ""][..], &["a", "y"][..]),
            (&["a", ""][..], &["z", "a", ""][..]),
            (&[""][..], &["q", "r"][..]),
        ] {
            assert_eq!(reverted(base, lines), v(base), "{base:?} {lines:?}");
        }
    }

    #[test]
    fn stage_applies_one_change_to_the_index_text() {
        let base = v(&["a\r", "b\r", "c\r", ""]);
        let lines = v(&["a", "B", "c", "d", ""]);
        let ch = changes(&base, &lines);
        assert_eq!(ch.len(), 2);
        assert_eq!(staged_text(&base, &lines, ch[0], true), "a\r\nB\r\nc\r\n");
        assert_eq!(staged_text(&base, &lines, ch[1], true), "a\r\nb\r\nc\r\nd\r\n");
        // lines added after a last line without a line break
        let base = v(&["a\r", "b"]);
        let lines = v(&["a", "b", "c"]);
        let ch = changes(&base, &lines);
        assert_eq!(staged_text(&base, &lines, ch[0], true), "a\r\nb\r\nc");
        let base = v(&["a", "b"]);
        assert_eq!(staged_text(&base, &lines, changes(&base, &lines)[0], false), "a\nb\nc");
    }
}
