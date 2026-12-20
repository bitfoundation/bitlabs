//! Explorer view (the repository's working tree as a folder tree) with file operations
//! (new file / folder, rename, delete), and the text file view it opens files in (editable,
//! see `editor.rs`).

use std::collections::{HashMap, HashSet};
use std::path::Path;

use crate::app::*;
use crate::editor::{self, EditState};
use crate::git::{self, Group, Kind};
use crate::ui::Menu;
use crate::win::{self, MenuItem};

/// Files larger than this are not loaded into the viewer.
pub const MAX_VIEW_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ERow {
    /// Path relative to the repository root, '/' separated. For compact folders (a chain of
    /// folders that each hold only one folder, shown as one row) the deepest folder's path.
    pub path: String,
    /// The label: the name, or "src/a/b" for compact folders.
    pub name: String,
    pub depth: u8,
    pub dir: bool,
}

impl ERow {
    /// Path of the row's first folder: `path` without the segments compacted into the row.
    fn start(&self) -> &str {
        let mut p = self.path.as_str();
        for _ in 0..self.name.matches('/').count() {
            p = p.rsplit_once('/').map(|(a, _)| a).unwrap_or(p);
        }
        p
    }

    /// The folder holding the row (None at the top level).
    pub fn parent(&self) -> Option<&str> {
        self.start().rsplit_once('/').map(|(a, _)| a)
    }

    /// The row shows `p`: its own path, or one of the folders compacted into it.
    fn covers(&self, p: &str) -> bool {
        self.path == p || (self.dir && p.len() >= self.start().len() && rebase_path(&self.path, p, "").is_some())
    }
}

#[derive(Default)]
pub struct Explorer {
    pub rows: Vec<ERow>,
    /// Expanded folders.
    pub open: HashSet<String>,
    /// Focused row, by path. It is the selected row unless `multi` holds the selection.
    pub sel: Option<String>,
    /// Multi-selection (Ctrl / Shift click, row paths); empty: the focused row alone is selected.
    pub multi: HashSet<String>,
    /// Anchor of a Shift range selection (row path).
    pub anchor: Option<String>,
    /// Ignored paths from `git ls-files --ignored --directory` (folders without the trailing '/').
    pub ignored: HashSet<String>,
    /// Git status of changed files: (kind, letter).
    pub deco: HashMap<String, (Kind, char)>,
    /// Folders that contain changes, with the kind used for their color.
    pub dir_deco: HashMap<String, Kind>,
    /// Copied (false) or cut (true) files and folders that Paste puts into a folder.
    pub clip: Option<(Vec<String>, bool)>,
    /// Rows being dragged, and the folder they would move into ("" the root, None no valid
    /// folder under the mouse); `dragging` once the mouse moved far enough.
    pub drag_src: Vec<String>,
    pub drop_dir: Option<String>,
    dragging: bool,
    /// A plain click on a row of the multi-selection: on mouse up, unless the click started a
    /// drag (which moves the whole selection), that row is selected alone.
    pending_click: Option<usize>,
    /// Type to navigate: the letters typed so far and the message time of the last one.
    type_prefix: String,
    type_time: i32,
}

impl Explorer {
    pub fn is_ignored(&self, path: &str) -> bool {
        if self.ignored.is_empty() {
            return false;
        }
        if self.ignored.contains(path) {
            return true;
        }
        let mut p = path;
        while let Some((parent, _)) = p.rsplit_once('/') {
            if self.ignored.contains(parent) {
                return true;
            }
            p = parent;
        }
        false
    }

    /// The selected row (a folder compacted into a row selects that row).
    pub fn sel_index(&self) -> Option<usize> {
        let s = self.sel.as_ref()?;
        self.rows.iter().position(|r| &r.path == s).or_else(|| self.rows.iter().position(|r| r.covers(s)))
    }

    /// `path` was cut and not pasted yet (it is dimmed).
    pub fn is_cut(&self, path: &str) -> bool {
        matches!(&self.clip, Some((p, true)) if p.iter().any(|p| p == path))
    }

    /// Row `i` is selected (part of the multi-selection, or the focused row without one).
    pub fn is_selected(&self, i: usize) -> bool {
        if self.multi.is_empty() {
            self.sel_index() == Some(i)
        } else {
            self.rows.get(i).is_some_and(|r| self.multi.contains(&r.path))
        }
    }

    /// Row `i` is one of two or more selected rows: its commands act on all of them.
    pub fn in_multi(&self, i: usize) -> bool {
        self.multi.len() > 1 && self.rows.get(i).is_some_and(|r| self.multi.contains(&r.path))
    }

    /// The selected rows, in row order.
    pub fn selected(&self) -> Vec<ERow> {
        if self.multi.is_empty() {
            self.sel_index().map(|i| self.rows[i].clone()).into_iter().collect()
        } else {
            self.rows.iter().filter(|r| self.multi.contains(&r.path)).cloned().collect()
        }
    }

    /// The rows a command on row `i` acts on: the multi-selection when `i` is part of it,
    /// otherwise row `i` alone. Rows inside a selected folder are left out (the folder takes
    /// them along).
    pub fn targets(&self, i: usize) -> Vec<ERow> {
        let rows = if self.in_multi(i) { self.selected() } else { self.rows.get(i).cloned().into_iter().collect() };
        let paths: Vec<String> = rows.iter().map(|r| r.path.clone()).collect();
        rows.into_iter().filter(|r| !paths.iter().any(|p| p != &r.path && is_under(&r.path, p))).collect()
    }

    /// Click / arrow selection, like VS Code's lists: Ctrl toggles row `i` in the selection,
    /// Shift selects the range from the anchor, neither selects it alone. Row `i` gets the focus.
    pub fn select(&mut self, i: usize, ctrl: bool, shift: bool) {
        let Some(path) = self.rows.get(i).map(|r| r.path.clone()) else { return };
        if shift {
            let a = self.anchor.as_ref().and_then(|p| self.rows.iter().position(|r| &r.path == p)).or(self.sel_index()).unwrap_or(i);
            let (lo, hi) = (a.min(i), a.max(i));
            self.anchor = Some(self.rows[a].path.clone());
            self.multi = self.rows[lo..=hi].iter().map(|r| r.path.clone()).collect();
        } else if ctrl {
            // the focused row was selected alone: it stays selected next to the new one
            if self.multi.is_empty() {
                if let Some(k) = self.sel_index() {
                    self.multi.insert(self.rows[k].path.clone());
                }
            }
            if !self.multi.remove(&path) {
                self.multi.insert(path.clone());
            }
            self.anchor = Some(path.clone());
        } else {
            self.multi.clear();
            self.anchor = Some(path.clone());
        }
        self.sel = Some(path);
    }

    /// Ctrl+arrow keys: moves the focus to row `i` and keeps the selection.
    pub fn focus_only(&mut self, i: usize) {
        let Some(path) = self.rows.get(i).map(|r| r.path.clone()) else { return };
        if self.multi.is_empty() {
            if let Some(k) = self.sel_index() {
                self.multi.insert(self.rows[k].path.clone());
            }
        }
        self.sel = Some(path);
    }

    /// Ctrl+A: selects every row shown.
    pub fn select_all(&mut self) {
        self.multi = self.rows.iter().map(|r| r.path.clone()).collect();
        if self.sel_index().is_none() {
            self.sel = self.rows.first().map(|r| r.path.clone());
        }
    }

    /// After the rows were rebuilt: the multi-selection keeps the rows still shown (a folder
    /// compacted into a row stands for that row).
    fn retain_multi(&mut self) {
        if self.multi.is_empty() {
            return;
        }
        let shown: HashSet<&str> = self.rows.iter().map(|r| r.path.as_str()).collect();
        let multi = std::mem::take(&mut self.multi);
        self.multi = multi.into_iter().filter_map(|p| if shown.contains(p.as_str()) { Some(p) } else { self.rows.iter().find(|r| r.covers(&p)).map(|r| r.path.clone()) }).collect();
    }
}

/// Type to navigate (VS Code's list keyboard navigation): the row whose name starts with
/// `prefix` (ignoring case), searching from the focused row `cur` on and wrapping around. A
/// new prefix (`fresh`, its first letter) starts after the focused row, so typing the same
/// letter again goes on to the next match; letters added to it keep a row that still matches.
pub fn type_nav(names: &[&str], cur: Option<usize>, prefix: &str, fresh: bool) -> Option<usize> {
    let n = names.len();
    let lower = prefix.to_lowercase();
    if n == 0 || lower.is_empty() {
        return None;
    }
    let (start, delta) = match cur {
        Some(c) => (c, usize::from(fresh)),
        None => (0, 0),
    };
    (0..n).map(|k| (start + k + delta) % n).find(|&i| names[i].to_lowercase().starts_with(&lower))
}

/// The name a copy pasted next to `name` gets, like VS Code's `explorer.incrementalNaming`
/// "simple": "a.txt" becomes "a copy.txt", "a copy.txt" "a copy 2.txt", "a copy 2.txt"
/// "a copy 3.txt" (a folder's name has no extension).
pub fn copy_name(name: &str, dir: bool) -> String {
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 && !dir => name.split_at(i),
        _ => (name, ""),
    };
    if let Some(at) = stem.rfind(" copy") {
        let (head, tail) = stem.split_at(at + 5);
        let num = tail.strip_prefix(' ').filter(|d| !d.is_empty() && d.len() < 10 && d.bytes().all(|b| b.is_ascii_digit())).and_then(|d| d.parse::<u64>().ok());
        if at > 0 && (tail.is_empty() || num.is_some()) {
            return format!("{head} {}{ext}", num.unwrap_or(1) + 1);
        }
    }
    format!("{stem} copy{ext}")
}

/// Copies a file, or a folder with everything in it.
fn copy_all(from: &Path, to: &Path, depth: u32) -> std::io::Result<()> {
    if std::fs::metadata(from)?.is_dir() {
        // a link back up the tree would copy forever
        if depth > 64 {
            return Err(std::io::Error::other("the folders are nested too deeply"));
        }
        std::fs::create_dir(to)?;
        for e in std::fs::read_dir(from)? {
            let e = e?;
            copy_all(&e.path(), &to.join(e.file_name()), depth + 1)?;
        }
        Ok(())
    } else {
        std::fs::copy(from, to).map(|_| ())
    }
}

fn join(rel: &str, name: &str) -> String {
    if rel.is_empty() { name.to_string() } else { format!("{rel}/{name}") }
}

/// The folder holding `rel` ("" the root).
fn parent_of(rel: &str) -> &str {
    rel.rsplit_once('/').map(|(p, _)| p).unwrap_or("")
}

/// The paths of a multi-selection for a dialog, one per line (at most 10, then "and N more").
fn path_list(paths: &[String]) -> String {
    let mut s = paths.iter().take(10).map(String::as_str).collect::<Vec<_>>().join("\n");
    if paths.len() > 10 {
        s += &format!("\n...and {} more", paths.len() - 10);
    }
    s
}

/// Entries of a folder: folders first, then files, each sorted by name (case-insensitive).
/// `.git` is left out.
pub fn list_dir(root: &Path, rel: &str) -> Vec<(String, bool)> {
    let dir = if rel.is_empty() { root.to_path_buf() } else { root.join(rel) };
    let Ok(rd) = std::fs::read_dir(&dir) else { return Vec::new() };
    let mut v: Vec<(String, bool)> = rd
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            if name == ".git" {
                return None;
            }
            let is_dir = e.file_type().map(|t| t.is_dir() || (t.is_symlink() && e.path().is_dir())).unwrap_or(false);
            Some((name, is_dir))
        })
        .collect();
    // folders first, then by name ignoring case (keys computed once, not per comparison)
    v.sort_by_cached_key(|(n, d)| (!*d, n.to_lowercase(), n.clone()));
    v
}

/// The only entry of folder `rel` when it is a folder (`.git` left out), for compact folders.
/// Stops reading after two entries.
fn only_subdir(root: &Path, rel: &str) -> Option<String> {
    let mut it = std::fs::read_dir(root.join(rel)).ok()?.filter_map(|e| e.ok()).filter(|e| e.file_name() != ".git");
    let e = it.next()?;
    if it.next().is_some() {
        return None;
    }
    let dir = e.file_type().map(|t| t.is_dir() || (t.is_symlink() && e.path().is_dir())).unwrap_or(false);
    dir.then(|| e.file_name().to_string_lossy().into_owned())
}

/// Visible rows: the root's entries plus the contents of every expanded folder. Like VS
/// Code's `explorer.compactFolders` (on by default), a chain of folders that each hold only
/// one folder is one row ("src/a/b"), expanded and collapsed by its deepest folder.
pub fn build_rows(root: &Path, open: &HashSet<String>) -> Vec<ERow> {
    fn walk(root: &Path, open: &HashSet<String>, rel: &str, depth: u8, out: &mut Vec<ERow>) {
        for (name, dir) in list_dir(root, rel) {
            let (mut path, mut name) = (join(rel, &name), name);
            // a link to a parent folder would compact forever
            for _ in 0..if dir { 32 } else { 0 } {
                let Some(child) = only_subdir(root, &path) else { break };
                name = format!("{name}/{child}");
                path = join(&path, &child);
            }
            let expand = dir && open.contains(&path) && depth < 64;
            out.push(ERow { path: path.clone(), name, depth, dir });
            if expand {
                walk(root, open, &path, depth + 1, out);
            }
        }
    }
    let mut out = Vec::new();
    walk(root, open, "", 0, &mut out);
    out
}

/// Ignored files and folders (folders are reported once, not their contents).
pub fn ignored(root: &Path) -> HashSet<String> {
    let o = git::run(root, &["ls-files", "--others", "--ignored", "--exclude-standard", "--directory", "-z"], None, true);
    o.text().split('\0').filter(|s| !s.is_empty()).map(|s| s.trim_end_matches('/').to_string()).collect()
}

/// Decodes file bytes as text: UTF-8 (with or without BOM) or UTF-16 with a BOM.
/// Returns None for binary content.
pub fn decode_text(bytes: &[u8]) -> Option<String> {
    let utf16 = |be: bool| {
        let units: Vec<u16> = bytes[2..].chunks_exact(2).map(|c| if be { u16::from_be_bytes([c[0], c[1]]) } else { u16::from_le_bytes([c[0], c[1]]) }).collect();
        String::from_utf16_lossy(&units)
    };
    if bytes.starts_with(&[0xFF, 0xFE]) {
        return Some(utf16(false));
    }
    if bytes.starts_with(&[0xFE, 0xFF]) {
        return Some(utf16(true));
    }
    let body = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    if git::is_binary(body) {
        return None;
    }
    Some(String::from_utf8_lossy(body).into_owned())
}

pub fn mtime(root: &Path, rel: &str) -> Option<std::time::SystemTime> {
    std::fs::metadata(root.join(rel)).and_then(|m| m.modified()).ok()
}

/// The lines of file text with the line break after each ("" after the last line). Like VS
/// Code, a line ends at "\r\n", "\n" or a lone "\r" (old Mac files).
pub fn lines_with_ends(text: &str) -> LinesWithEnds<'_> {
    LinesWithEnds { rest: Some(text) }
}

pub struct LinesWithEnds<'a> {
    rest: Option<&'a str>,
}

impl<'a> Iterator for LinesWithEnds<'a> {
    type Item = (&'a str, &'a str);

    fn next(&mut self) -> Option<(&'a str, &'a str)> {
        let s = self.rest?;
        let Some(i) = s.bytes().position(|b| b == b'\n' || b == b'\r') else {
            self.rest = None;
            return Some((s, ""));
        };
        let n = if s[i..].starts_with("\r\n") { 2 } else { 1 };
        self.rest = Some(&s[i + n..]);
        Some((&s[..i], &s[i..i + n]))
    }
}

/// Splits file text into lines; true when the file is saved with CRLF. Like VS Code, that's
/// when more than half of the line breaks have a CR (a lone CR counts), so a stray CRLF doesn't
/// turn an LF file into a CRLF one; and a file with mixed line breaks gets that one line break
/// everywhere, but only when it is saved after an edit.
pub fn split_lines(text: &str) -> (Vec<String>, bool) {
    let (mut cr, mut lf) = (0usize, 0usize);
    let lines = lines_with_ends(text)
        .map(|(l, end)| {
            cr += end.starts_with('\r') as usize;
            lf += (end == "\n") as usize;
            l.to_string()
        })
        .collect();
    (lines, cr > lf)
}

/// Builds the text view of a file (or a message when it can't be shown).
pub fn load_text(root: &Path, rel: &str) -> MainView {
    let name = short_name(rel).to_string();
    let p = root.join(rel);
    let meta = match std::fs::metadata(&p) {
        Ok(m) => m,
        Err(e) => return MainView::Message(name, format!("The file could not be read: {e}")),
    };
    if meta.len() > MAX_VIEW_BYTES {
        return MainView::Message(name, format!("The file is not displayed because it is too large ({:.1} MB).", meta.len() as f64 / 1048576.0));
    }
    let bytes = match std::fs::read(&p) {
        Ok(b) => b,
        Err(e) => return MainView::Message(name, format!("The file could not be read: {e}")),
    };
    let Some((text, enc, lossless)) = editor::decode(&bytes) else {
        return MainView::Message(name, "The file is not displayed because it is binary.".into());
    };
    let (lines, crlf) = split_lines(&text);
    // a file with invalid UTF-8 / UTF-16 is shown read-only: saving would change those bytes
    let ed = EditState::new(&lines, enc, crlf, lossless);
    MainView::File(FileView { title: name, path: rel.to_string(), lines, conflicts: Vec::new(), change: None, mtime: meta.modified().ok(), ed, nav: None })
}

impl App {
    pub fn explorer_active(&self) -> bool {
        self.st.sidebar_visible && self.st.side_view == 1
    }

    /// Activity bar click: switches the side bar to `view` (0 Source Control, 1 Explorer, 2 Search);
    /// clicking the view that is already shown hides the side bar, like VS Code.
    pub fn set_side_view(&mut self, view: u8) {
        if self.st.sidebar_visible && self.st.side_view == view {
            self.set_sidebar_visible(false);
            return;
        }
        if view == 2 {
            // the keyboard goes to the search box
            self.open_search(false, false);
            return;
        }
        self.st.side_view = view;
        self.focus = if view == 1 { Focus::Explorer } else { Focus::Changes };
        self.set_sidebar_visible(true);
        if view == 1 {
            self.rebuild_explorer();
            self.explorer_auto_reveal();
            // picks up the ignored files for the dimmed entries
            self.refresh();
        }
    }

    /// Re-reads the expanded folders and the git decorations.
    pub fn rebuild_explorer(&mut self) {
        let Some(root) = self.folder() else {
            self.ex.rows.clear();
            return;
        };
        let mut deco = HashMap::new();
        let mut dir_deco: HashMap<String, Kind> = HashMap::new();
        let files = self.repo.as_ref().map(|r| r.status.files.as_slice()).unwrap_or(&[]);
        // conflicts win over working tree changes, which win over staged ones
        for g in [Group::Staged, Group::Changes, Group::Untracked, Group::Merge] {
            for f in files.iter().filter(|f| f.group == g) {
                // as a path of the open folder; files of the repository outside it aren't shown
                let path = self.pmap.to_folder(&f.path);
                if path.contains(':') || path.starts_with("//") {
                    continue;
                }
                deco.insert(path.clone(), (f.kind, f.letter()));
                let mut p = path.as_str();
                while let Some((parent, _)) = p.rsplit_once('/') {
                    let e = dir_deco.entry(parent.to_string()).or_insert(f.kind);
                    if f.kind == Kind::Conflict {
                        *e = Kind::Conflict;
                    }
                    p = parent;
                }
            }
        }
        self.ex.deco = deco;
        self.ex.dir_deco = dir_deco;
        self.ex.rows = build_rows(&root, &self.ex.open);
        self.ex.retain_multi();
        self.clamp_scroll(Area::Explorer);
        self.invalidate();
    }

    /// Selects row `i` alone and gives it the focus.
    pub fn explorer_select(&mut self, i: usize) {
        self.explorer_select_ex(i, false, false);
    }

    /// Selects row `i` with Ctrl (toggle) or Shift (range) held, like a click.
    pub fn explorer_select_ex(&mut self, i: usize, ctrl: bool, shift: bool) {
        if i < self.ex.rows.len() {
            self.ex.select(i, ctrl, shift);
            self.focus = Focus::Explorer;
            self.invalidate();
        }
    }

    /// Mouse down on row `i`. Ctrl / Shift change the selection without opening anything. A
    /// plain click opens the row, except on a row of the multi-selection: that waits for the
    /// mouse up, since dragging it moves the whole selection.
    pub fn explorer_press(&mut self, i: usize, x: i32, y: i32, ctrl: bool, shift: bool) {
        if ctrl || shift {
            self.explorer_select_ex(i, ctrl, shift);
            self.explorer_drag_start(i, x, y);
        } else if self.ex.in_multi(i) {
            self.ex.sel = Some(self.ex.rows[i].path.clone());
            self.focus = Focus::Explorer;
            self.explorer_drag_start(i, x, y);
            self.ex.pending_click = Some(i);
        } else {
            // dragging the row onto a folder moves it there
            self.explorer_drag_start(i, x, y);
            self.explorer_activate(i, false);
        }
    }

    /// Opens the files among the selected rows in kept-open tabs (Enter, or Open in the
    /// context menu of a multi-selection).
    pub fn explorer_open_selected(&mut self) {
        let files: Vec<String> = self.ex.selected().into_iter().filter(|r| !r.dir).map(|r| r.path).collect();
        if files.is_empty() {
            return;
        }
        for f in files {
            self.open_file_viewer(f, true);
        }
        self.focus = Focus::Main;
    }

    /// Collapses / expands the folder at row `i` (`expand`: None toggles).
    pub fn toggle_explorer_dir(&mut self, i: usize, expand: Option<bool>) {
        let Some(r) = self.ex.rows.get(i).cloned() else { return };
        if !r.dir {
            return;
        }
        self.explorer_select(i);
        let open = self.ex.open.contains(&r.path);
        let want = expand.unwrap_or(!open);
        if want == open {
            return;
        }
        if want {
            self.ex.open.insert(r.path);
        } else {
            let prefix = format!("{}/", r.path);
            self.ex.open.retain(|p| p != &r.path && !p.starts_with(&prefix));
        }
        self.rebuild_explorer();
    }

    pub fn explorer_collapse_all(&mut self) {
        self.ex.open.clear();
        self.rebuild_explorer();
    }

    /// Click / Enter: toggles a folder, opens a file (a preview tab unless `pin`).
    pub fn explorer_activate(&mut self, i: usize, pin: bool) {
        let Some(r) = self.ex.rows.get(i).cloned() else { return };
        if r.dir {
            self.toggle_explorer_dir(i, None);
        } else {
            self.explorer_select(i);
            self.open_file_viewer(r.path, pin);
            // Enter / double click: the keys go to the editor
            if pin {
                self.focus = Focus::Main;
            }
        }
    }

    /// Opens the read-only text view of `rel` in a tab.
    pub fn open_file_viewer(&mut self, rel: String, pin: bool) {
        let Some(root) = self.folder() else { return };
        if self.open_tab(format!("file:{rel}"), pin) && matches!(self.view, MainView::File(_) | MainView::Message(..)) {
            return;
        }
        self.view_gen += 1;
        let gen = self.view_gen;
        self.mark_tab_gen(gen);
        self.view = MainView::Loading(rel.clone());
        let tx = self.tx.clone();
        let hwnd = self.hwnd as isize;
        std::thread::spawn(move || {
            let view = load_text(&root, &rel);
            let _ = tx.send(JobResult::View { gen, view, keep_scroll: false });
            post(hwnd);
        });
        self.invalidate();
    }

    /// Reloads the active text view when its file changed on disk (keeps the scroll position).
    pub fn reload_text_view_if_changed(&mut self) {
        let Some(root) = self.folder() else { return };
        let MainView::File(f) = &self.view else { return };
        if f.change.is_some() || f.ed.dirty() {
            return;
        }
        let rel = f.path.clone();
        let now = mtime(&root, &rel);
        if now.is_some() && now == f.mtime {
            return;
        }
        self.view_gen += 1;
        let gen = self.view_gen;
        self.mark_tab_gen(gen);
        let tx = self.tx.clone();
        let hwnd = self.hwnd as isize;
        std::thread::spawn(move || {
            let view = load_text(&root, &rel);
            let _ = tx.send(JobResult::View { gen, view, keep_scroll: true });
            post(hwnd);
        });
    }

    /// Context menu of a multi-selection (row `i` is one of its rows).
    fn explorer_multi_menu(&mut self, i: usize, m: &mut Menu) -> Vec<MenuItem> {
        let sel = self.ex.selected();
        let Some(root) = self.folder() else { return Vec::new() };
        let files = sel.iter().filter(|r| !r.dir).count();
        let rel = sel.iter().map(|r| r.path.clone()).collect::<Vec<_>>().join("\r\n");
        let abs = sel.iter().map(|r| root.join(&r.path).display().to_string().replace('/', "\\")).collect::<Vec<_>>().join("\r\n");
        vec![
            m.it_if(if files > 1 { "Open Files\tEnter" } else { "Open\tEnter" }, files > 0, |a| a.explorer_open_selected()),
            MenuItem::Sep,
            m.it("Cut\tCtrl+X", move |a| a.explorer_clip(i, true)),
            m.it("Copy\tCtrl+C", move |a| a.explorer_clip(i, false)),
            m.it_if("Paste\tCtrl+V", self.ex.clip.is_some(), move |a| a.explorer_paste(i)),
            MenuItem::Sep,
            m.it("Copy Path", move |a| win::set_clipboard(a.hwnd, &abs)),
            m.it("Copy Relative Path", move |a| win::set_clipboard(a.hwnd, &rel)),
            MenuItem::Sep,
            m.it(&format!("Delete {} Items\tDel", sel.len()), move |a| a.explorer_delete(i)),
            MenuItem::Sep,
            m.it("Select All\tCtrl+A", |a| a.explorer_select_all()),
            m.it("Refresh Explorer\tF5", |a| a.refresh()),
            m.it("Collapse Folders in Explorer", |a| a.explorer_collapse_all()),
        ]
    }

    pub fn explorer_select_all(&mut self) {
        self.ex.select_all();
        self.focus = Focus::Explorer;
        self.invalidate();
    }

    /// Context menu of Explorer row `i` (usize::MAX: empty space).
    pub fn explorer_menu(&mut self, i: usize, m: &mut Menu) -> Vec<MenuItem> {
        if self.ex.in_multi(i) {
            return self.explorer_multi_menu(i, m);
        }
        let mut v = vec![m.it("New File...", move |a| a.explorer_new(i, false)), m.it("New Folder...", move |a| a.explorer_new(i, true)), MenuItem::Sep];
        let root = self.folder();
        if let (Some(r), Some(root)) = (self.ex.rows.get(i).cloned(), root.clone()) {
            // a Windows path for the clipboard and explorer.exe (the relative path is '/' separated)
            let abs = root.join(&r.path).display().to_string().replace('/', "\\");
            let (a1, a2, a3) = (abs.clone(), abs.clone(), abs);
            let rel = r.path.clone();
            // a folder opens the terminal in itself, a file in the folder that holds it
            let full = root.join(&r.path);
            let term_dir = if r.dir { full } else { full.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| root.clone()) };
            if r.dir {
                let open = self.ex.open.contains(&r.path);
                v.push(m.it(if open { "Collapse" } else { "Expand" }, move |a| a.toggle_explorer_dir(i, Some(!open))));
            } else {
                let (p1, p2) = (r.path.clone(), r.path.clone());
                v.push(m.it("Open\tEnter", move |a| a.open_file_viewer(p1, true)));
                // the repository may be in a parent folder or a subfolder: its paths differ
                let p2 = self.repo_path(&p2);
                let change = self.status().zip(p2).and_then(|(s, p2)| {
                    [Group::Merge, Group::Changes, Group::Untracked, Group::Staged].iter().find_map(|g| s.files.iter().find(|f| f.group == *g && f.path == p2).cloned())
                });
                v.push(m.it_if("Open Changes", change.is_some(), move |a| {
                    if let Some(c) = change {
                        a.open_change(c, true);
                    }
                }));
                v.push(m.it("Open with Default App", move |_| win::shell_open(&a1)));
            }
            v.push(MenuItem::Sep);
            v.push(m.it("Reveal in File Explorer", move |_| win::reveal(&a2)));
            v.push(m.it("Open in Integrated Terminal", move |a| a.new_terminal_in(term_dir)));
            if r.dir {
                v.push(MenuItem::Sep);
                v.push(m.it("Find in Folder...\tShift+Alt+F", move |a| a.explorer_find_in_folder(i)));
            }
            v.push(MenuItem::Sep);
            v.push(m.it("Cut\tCtrl+X", move |a| a.explorer_clip(i, true)));
            v.push(m.it("Copy\tCtrl+C", move |a| a.explorer_clip(i, false)));
            v.push(m.it_if("Paste\tCtrl+V", self.ex.clip.is_some(), move |a| a.explorer_paste(i)));
            v.push(MenuItem::Sep);
            v.push(m.it("Copy Path", move |a| win::set_clipboard(a.hwnd, &a3)));
            v.push(m.it("Copy Relative Path", move |a| win::set_clipboard(a.hwnd, &rel)));
            v.push(MenuItem::Sep);
            v.push(m.it("Rename...\tF2", move |a| a.explorer_rename(i)));
            v.push(m.it("Delete\tDel", move |a| a.explorer_delete(i)));
            v.push(MenuItem::Sep);
        } else if root.is_some() {
            v.push(m.it_if("Paste\tCtrl+V", self.ex.clip.is_some(), move |a| a.explorer_paste(i)));
            v.push(MenuItem::Sep);
        }
        v.push(m.it("Refresh Explorer\tF5", |a| a.refresh()));
        v.push(m.it("Collapse Folders in Explorer", |a| a.explorer_collapse_all()));
        v
    }
}

/// Checks a name typed for a new file / folder ('/' separated segments allowed when
/// `nested`); returns it with '\' turned into '/', or the problem.
pub fn validate_name(input: &str, nested: bool) -> Result<String, String> {
    let name = input.trim().replace('\\', "/");
    let name = name.trim_matches('/');
    if name.is_empty() {
        return Err("A file or folder name must be provided.".into());
    }
    if !nested && name.contains('/') {
        return Err("The name can't contain '/' or '\\'.".into());
    }
    for seg in name.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return Err(format!("The name '{name}' is not valid."));
        }
        if seg.chars().any(|c| matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*') || (c as u32) < 0x20) {
            return Err(format!("The name '{seg}' is not valid: it can't contain < > : \" | ? * or control characters."));
        }
        if seg.ends_with('.') || seg.ends_with(' ') {
            return Err(format!("The name '{seg}' is not valid: it can't end with a dot or a space."));
        }
        let stem = seg.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
        // COM1..9 / LPT1..9, also with the superscript digits Windows reserves (COM¹)
        let port = stem.chars().nth(3).filter(|_| stem.chars().count() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT")));
        let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL") || port.is_some_and(|c| c.is_ascii_digit() || matches!(c, '\u{B9}' | '\u{B2}' | '\u{B3}'));
        if reserved {
            return Err(format!("The name '{seg}' is reserved by Windows."));
        }
        if seg.eq_ignore_ascii_case(".git") {
            return Err("The name '.git' is reserved by Git.".into());
        }
    }
    Ok(name.to_string())
}

/// Replaces the `old` prefix of path `p` (the path itself or something inside it) with `new`.
/// An entry spelled exactly like the last component of `p` exists in its folder (a check
/// by path alone ignores case on Windows).
fn exact_entry_exists(p: &Path) -> bool {
    let (Some(dir), Some(name)) = (p.parent(), p.file_name()) else { return false };
    std::fs::read_dir(dir).map(|it| it.flatten().any(|e| e.file_name() == name)).unwrap_or(false)
}

/// Path `p` is `dir` or inside it.
pub fn is_under(p: &str, dir: &str) -> bool {
    p == dir || p.strip_prefix(dir).is_some_and(|rest| rest.starts_with('/'))
}

fn rebase_path(p: &str, old: &str, new: &str) -> Option<String> {
    if p == old {
        Some(new.to_string())
    } else {
        p.strip_prefix(old).and_then(|rest| rest.strip_prefix('/')).map(|rest| join(new, rest))
    }
}

impl App {
    /// Folder that new files go into for Explorer row `i` (usize::MAX: the root): the
    /// folder itself, or a file's parent.
    fn explorer_dir_of(&self, i: usize) -> String {
        match self.ex.rows.get(i) {
            Some(r) if r.dir => r.path.clone(),
            Some(r) => r.path.rsplit_once('/').map(|(p, _)| p.to_string()).unwrap_or_default(),
            None => String::new(),
        }
    }

    /// Row the Explorer commands act on: the selected one, else the root.
    pub fn explorer_target(&self) -> usize {
        self.ex.sel_index().unwrap_or(usize::MAX)
    }

    /// Expands the folders down to `rel`, selects it and scrolls it into view.
    pub fn explorer_reveal(&mut self, rel: &str) {
        let mut p = rel;
        while let Some((parent, _)) = p.rsplit_once('/') {
            self.ex.open.insert(parent.to_string());
            p = parent;
        }
        self.ex.sel = Some(rel.to_string());
        self.ex.multi.clear();
        self.ex.anchor = Some(rel.to_string());
        self.rebuild_explorer();
        if let Some(i) = self.ex.sel_index() {
            self.reveal_row(Area::Explorer, i);
        }
    }

    /// Like `explorer_reveal` for several paths (pasted or moved ones): all of them are
    /// selected, the first one has the focus.
    fn explorer_reveal_all(&mut self, paths: &[String]) {
        let Some(first) = paths.first() else { return };
        self.explorer_reveal(first);
        if paths.len() > 1 {
            for p in paths {
                let mut p = p.as_str();
                while let Some((parent, _)) = p.rsplit_once('/') {
                    self.ex.open.insert(parent.to_string());
                    p = parent;
                }
            }
            self.ex.multi = paths.iter().cloned().collect();
            self.rebuild_explorer();
        }
    }

    /// "Reveal in Explorer" of an editor tab (Alt+Shift+R for the active one): shows the
    /// Explorer, selects file `rel` in it and gives it the keyboard.
    pub fn reveal_in_explorer(&mut self, rel: &str) {
        if rel.is_empty() || self.folder().is_none() {
            return;
        }
        if !self.explorer_active() {
            self.set_side_view(1);
        }
        self.explorer_reveal(rel);
        self.focus = Focus::Explorer;
        unsafe {
            windows_sys::Win32::UI::Input::KeyboardAndMouse::SetFocus(self.hwnd);
        }
        self.invalidate();
    }

    /// The file of editor tab `i` (a file or diff view), when it is on disk: what
    /// "Reveal in Explorer" can show.
    pub fn tab_reveal_path(&self, i: usize) -> Option<String> {
        // as a path of the open folder (a diff's path is the repository's)
        let p = self.view_file(self.tabs.get(i).map(|_| self.tab_view(i))?)?;
        self.folder()?.join(&p).is_file().then_some(p)
    }

    /// "New File..." / "New Folder..." in the folder of row `i`. Like VS Code, a name with
    /// '/' creates the folders in between.
    pub fn explorer_new(&mut self, i: usize, folder: bool) {
        if self.folder().is_none() {
            return;
        }
        if !self.explorer_active() {
            self.set_side_view(1);
        }
        let dir = self.explorer_dir_of(i);
        let prompt = match (folder, dir.is_empty()) {
            (false, true) => "New file name".to_string(),
            (true, true) => "New folder name".to_string(),
            (false, false) => format!("New file name in '{dir}'"),
            (true, false) => format!("New folder name in '{dir}'"),
        };
        self.input(&prompt, "", move |a, name| {
            let Some(root) = a.folder() else { return };
            let name = match validate_name(&name, true) {
                Ok(n) => n,
                Err(e) => return a.error(e),
            };
            let rel = join(&dir, &name);
            let abs = root.join(&rel);
            if std::fs::symlink_metadata(&abs).is_ok() {
                return a.error(format!("A file or folder '{name}' already exists at this location. Choose a different name."));
            }
            let made = if folder {
                std::fs::create_dir_all(&abs)
            } else {
                abs.parent().map(std::fs::create_dir_all).unwrap_or(Ok(())).and_then(|_| std::fs::OpenOptions::new().write(true).create_new(true).open(&abs).map(|_| ()))
            };
            if let Err(e) = made {
                return a.error(format!("Unable to create '{rel}': {e}"));
            }
            a.explorer_reveal(&rel);
            if !folder {
                a.open_file_viewer(rel, true);
                a.focus = Focus::Main;
            }
            a.refresh();
        });
    }

    /// "Rename..." (F2) of row `i`. Open tabs follow the renamed file or folder.
    pub fn explorer_rename(&mut self, i: usize) {
        let Some(r) = self.ex.rows.get(i).cloned() else { return };
        let parent = r.path.rsplit_once('/').map(|(p, _)| p.to_string()).unwrap_or_default();
        let old = r.path.clone();
        // a compact folders row renames its deepest folder
        let cur = short_name(&r.path).to_string();
        self.input(&format!("New name for '{cur}'"), &cur, move |a, name| {
            let Some(root) = a.folder() else { return };
            let name = match validate_name(&name, false) {
                Ok(n) => n,
                Err(e) => return a.error(e),
            };
            let new = join(&parent, &name);
            if new == old {
                return;
            }
            // a case-only rename is allowed when the name is the same file (Windows folders
            // ignore case); in a case-sensitive folder (made by WSL) another file can have that
            // name, and renaming over it would replace it
            let same_file = new.to_lowercase() == old.to_lowercase() && !exact_entry_exists(&root.join(&new));
            if !same_file && std::fs::symlink_metadata(root.join(&new)).is_ok() {
                return a.error(format!("A file or folder '{name}' already exists at this location. Choose a different name."));
            }
            if let Err(e) = std::fs::rename(root.join(&old), root.join(&new)) {
                return a.error(format!("Unable to rename '{old}': {e}"));
            }
            a.ex.open = a.ex.open.iter().map(|p| rebase_path(p, &old, &new).unwrap_or_else(|| p.clone())).collect();
            a.renamed_in_tabs(&old, &new);
            a.explorer_reveal(&new);
            a.refresh();
        });
        // like VS Code, the name is selected without its extension, so typing replaces just it
        let stem = match cur.rfind('.') {
            Some(k) if k > 0 && !r.dir => cur[..k].encode_utf16().count(),
            _ => cur.encode_utf16().count(),
        };
        unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::SendMessageW(self.overlay_edit, 0x00B1 /* EM_SETSEL */, 0, stem as isize);
        }
    }

    /// Points the file tabs under `old` to `new` (unsaved edits are kept), in every editor
    /// group.
    fn renamed_in_tabs(&mut self, old: &str, new: &str) {
        self.each_group(|a| a.renamed_in_group(old, new));
        self.invalidate();
    }

    fn renamed_in_group(&mut self, old: &str, new: &str) {
        for i in 0..self.tabs.len() {
            // by the tab's key: a file tab still loading, or showing a message (binary, too
            // large), follows too
            let Some(p) = self.tabs[i].key.strip_prefix("file:").and_then(|k| rebase_path(k, old, new)) else { continue };
            self.tabs[i].key = format!("file:{p}");
            let v = if i == self.tab_active { &mut self.view } else { &mut self.tabs[i].view };
            match v {
                MainView::File(f) if f.change.is_none() => {
                    f.title = short_name(&p).to_string();
                    f.path = p.clone();
                }
                MainView::Message(t, _) => *t = short_name(&p).to_string(),
                // still loading the old path: that load is dropped and the new path loads
                MainView::Loading(_) => {
                    *v = MainView::Loading(p.clone());
                    self.view_gen += 1;
                    let gen = self.view_gen;
                    self.tabs[i].gen = gen;
                    if let Some(root) = self.folder() {
                        let (tx, hwnd) = (self.tx.clone(), self.hwnd as isize);
                        std::thread::spawn(move || {
                            let view = load_text(&root, &p);
                            let _ = tx.send(JobResult::View { gen, view, keep_scroll: false });
                            post(hwnd);
                        });
                    }
                }
                _ => {}
            }
        }
    }

    /// "Delete Permanently" (Shift+Del) of row `i` (with the rest of the multi-selection when
    /// it is part of one), like VS Code: deletes it for good, without the Recycle Bin, after a
    /// confirmation, and closes its tabs.
    pub fn explorer_delete_permanently(&mut self, i: usize) {
        let rows = self.ex.targets(i);
        let Some(r) = rows.first() else { return };
        let message = match rows.len() {
            1 if r.dir => format!("Are you sure you want to permanently delete '{}' and its contents?", short_name(&r.path)),
            1 => format!("Are you sure you want to permanently delete '{}'?", short_name(&r.path)),
            n if rows.iter().any(|r| r.dir) => format!("Are you sure you want to permanently delete the following {n} files and folders and their contents?"),
            n => format!("Are you sure you want to permanently delete the following {n} files?"),
        };
        let paths: Vec<String> = rows.iter().map(|r| r.path.clone()).collect();
        let unsaved = self.all_tabs().into_iter().filter(|&(g, k)| self.group_tab_dirty(g, k) && self.group_tabs(g)[k].key.strip_prefix("file:").is_some_and(|p| paths.iter().any(|d| is_under(p, d)))).count();
        let mut detail = if rows.len() > 1 { format!("{}\n\n", path_list(&paths)) } else { String::new() };
        detail += &match unsaved {
            0 => "This action is irreversible!".to_string(),
            1 => "This action is irreversible! You are deleting a file with unsaved changes. Its tab keeps them.".to_string(),
            n => format!("This action is irreversible! You are deleting {n} files with unsaved changes. Their tabs keep them."),
        };
        self.confirm(&message, &detail, &["Delete"], move |a, _| {
            let Some(root) = a.folder() else { return };
            // a path inside another one deleted first is gone already
            let (done, left): (Vec<String>, Vec<String>) = paths.into_iter().partition(|p| delete_permanently(&root.join(p)) || std::fs::symlink_metadata(root.join(p)).is_err());
            if !done.is_empty() {
                a.explorer_deleted(&done);
            }
            if !left.is_empty() {
                a.error(format!("Unable to delete {}.", left.iter().map(|p| format!("'{p}'")).collect::<Vec<_>>().join(", ")));
            }
        });
    }

    /// "Delete" (Del) of row `i` (with the rest of the multi-selection when it is part of
    /// one): moves it to the Recycle Bin after a confirmation and closes its tabs.
    pub fn explorer_delete(&mut self, i: usize) {
        let rows = self.ex.targets(i);
        let Some(r) = rows.first() else { return };
        let message = match rows.len() {
            1 if r.dir => format!("Are you sure you want to delete '{}' and its contents?", short_name(&r.path)),
            1 => format!("Are you sure you want to delete '{}'?", short_name(&r.path)),
            n if rows.iter().any(|r| r.dir) => format!("Are you sure you want to delete the following {n} files and folders and their contents?"),
            n => format!("Are you sure you want to delete the following {n} files?"),
        };
        let paths: Vec<String> = rows.iter().map(|r| r.path.clone()).collect();
        // like VS Code, unsaved edits of the files deleted are mentioned (their tabs stay open)
        let unsaved = self.all_tabs().into_iter().filter(|&(g, k)| self.group_tab_dirty(g, k) && self.group_tabs(g)[k].key.strip_prefix("file:").is_some_and(|p| paths.iter().any(|d| is_under(p, d)))).count();
        let restore = match (rows.len(), r.dir) {
            (1, true) => "You can restore this folder from the Recycle Bin.",
            (1, false) => "You can restore this file from the Recycle Bin.",
            _ => "You can restore these files and folders from the Recycle Bin.",
        };
        let mut detail = if rows.len() > 1 { format!("{}\n\n", path_list(&paths)) } else { String::new() };
        detail += &match unsaved {
            0 => restore.to_string(),
            1 => format!("{restore} You are deleting a file with unsaved changes. Its tab keeps them."),
            n => format!("{restore} You are deleting {n} files with unsaved changes. Their tabs keep them."),
        };
        self.confirm(&message, &detail, &["Move to Recycle Bin"], move |a, _| {
            let Some(root) = a.folder() else { return };
            let abs: Vec<std::path::PathBuf> = paths.iter().map(|p| root.join(p)).collect();
            // one shell call for many (one per file is slow); declined deleting for good (no
            // Recycle Bin there): not asked again
            if abs.len() > 1 && recycle_many(&abs) == Some(false) {
                let done: Vec<String> = paths.iter().filter(|p| std::fs::symlink_metadata(root.join(p)).is_err()).cloned().collect();
                return a.explorer_deleted(&done);
            }
            // the shell stops at the first failure: the rest get their own try
            let failed: Vec<String> = paths.iter().filter(|p| std::fs::symlink_metadata(root.join(p)).is_ok() && !recycle(&root.join(p))).cloned().collect();
            let done: Vec<String> = paths.iter().filter(|p| !failed.contains(p)).cloned().collect();
            if !done.is_empty() {
                a.explorer_deleted(&done);
            }
            if failed.is_empty() {
                return;
            }
            // the dialog promised the Recycle Bin: deleting for good needs its own yes
            let detail = match failed.len() {
                1 => format!("'{}' can't be restored after this.", failed[0]),
                _ => format!("{}\n\nThey can't be restored after this.", path_list(&failed)),
            };
            a.confirm("Failed to delete using the Recycle Bin. Do you want to permanently delete instead?", &detail, &["Delete Permanently"], move |a, _| {
                let Some(root) = a.folder() else { return };
                let (done, left): (Vec<String>, Vec<String>) = failed.into_iter().partition(|p| delete_permanently(&root.join(p)));
                if !done.is_empty() {
                    a.explorer_deleted(&done);
                }
                if !left.is_empty() {
                    a.error(format!("Unable to delete {}.", left.iter().map(|p| format!("'{p}'")).collect::<Vec<_>>().join(", ")));
                }
            });
        });
    }

    /// After deleting `paths`: closes their tabs and selects the row that takes their place.
    fn explorer_deleted(&mut self, paths: &[String]) {
        let gone = |p: &str| paths.iter().any(|d| is_under(p, d));
        // close the tabs of the deleted files; ones with unsaved changes stay open (saving
        // creates the file again), like VS Code
        self.each_group(|a| {
            for k in (0..a.tabs.len()).rev() {
                let closed = a.tabs[k].key.strip_prefix("file:").is_some_and(gone);
                if closed && !a.tab_dirty(k) {
                    a.close_tab_now(k);
                }
            }
        });
        self.ex.open.retain(|p| !gone(p));
        if let Some((list, _)) = &mut self.ex.clip {
            list.retain(|p| !gone(p));
            if list.is_empty() {
                self.ex.clip = None;
            }
        }
        // select the row that takes their place: the next one left, else the one before
        let hit: Vec<usize> = (0..self.ex.rows.len()).filter(|&k| gone(&self.ex.rows[k].path)).collect();
        if let (Some(&lo), Some(&hi)) = (hit.first(), hit.last()) {
            let next = self.ex.rows.iter().skip(hi + 1).find(|x| !gone(&x.path)).or_else(|| (0..lo).rev().map(|k| &self.ex.rows[k]).find(|x| !gone(&x.path))).map(|x| x.path.clone());
            self.ex.sel = next.clone();
            self.ex.anchor = next;
            self.ex.multi.clear();
        }
        self.rebuild_explorer();
        self.refresh();
    }

    /// Like VS Code's `explorer.autoReveal` (on by default): when the active tab shows a file
    /// (or its changes), the Explorer, if shown, expands its folders, selects it and scrolls it
    /// into view, without taking the keyboard.
    pub fn explorer_auto_reveal(&mut self) {
        // only the active editor group's tab is revealed
        if !self.explorer_active() || self.in_other_group() {
            return;
        }
        let Some(rel) = self.tabs.get(self.tab_active).and_then(|t| self.key_file(&t.key)) else { return };
        if let Some(i) = self.ex.rows.iter().position(|r| r.path == rel) {
            // a file of the multi-selection (opened from it) keeps the selection
            if !self.ex.multi.contains(&rel) {
                self.ex.multi.clear();
                self.ex.anchor = Some(rel.clone());
            }
            self.ex.sel = Some(rel);
            self.reveal_row(Area::Explorer, i);
            self.invalidate();
        } else if self.folder().is_some_and(|r| r.join(&rel).is_file()) {
            self.explorer_reveal(&rel);
        }
    }

    /// A character typed while the Explorer has the keyboard: goes to the next row whose name
    /// starts with the letters typed (VS Code's "type to navigate"). The letters reset after a
    /// pause, measured with the messages' time, so no timer runs. False when not handled.
    pub fn explorer_type(&mut self, unit: u16, time: i32) -> bool {
        if self.focus != Focus::Explorer || !self.explorer_active() || self.overlay.is_some() {
            return false;
        }
        // Space opens the selected file (on its key down), control characters are shortcuts
        let Some(c) = char::from_u32(unit as u32).filter(|c| !c.is_control() && *c != ' ') else { return false };
        // VS Code clears the typed word after 800 ms
        let fresh = self.ex.type_prefix.is_empty() || time.wrapping_sub(self.ex.type_time) as u32 > 800;
        if fresh {
            self.ex.type_prefix.clear();
        }
        self.ex.type_time = time;
        self.ex.type_prefix.push(c);
        let names: Vec<&str> = self.ex.rows.iter().map(|r| r.name.as_str()).collect();
        if let Some(i) = type_nav(&names, self.ex.sel_index(), &self.ex.type_prefix, fresh) {
            self.explorer_select(i);
            self.reveal_row(Area::Explorer, i);
            self.invalidate();
        }
        true
    }

    /// Type to navigate in the Changes, Branches and Search lists, like the Explorer's (VS
    /// Code's list keyboard navigation): the next row whose label starts with the letters typed
    /// becomes the selected one, as with the arrow keys.
    pub fn list_type(&mut self, unit: u16, time: i32) -> bool {
        if self.overlay.is_some() || !matches!(self.focus, Focus::Changes | Focus::Branches | Focus::Search) {
            return false;
        }
        let Some(c) = char::from_u32(unit as u32).filter(|c| !c.is_control() && *c != ' ') else { return false };
        let fresh = self.type_prefix.is_empty() || time.wrapping_sub(self.type_time) as u32 > 800;
        if fresh {
            self.type_prefix.clear();
        }
        self.type_time = time;
        self.type_prefix.push(c);
        let base = |p: &str| p.rsplit('/').next().unwrap_or(p).to_string();
        let (names, cur): (Vec<String>, Option<usize>) = match self.focus {
            Focus::Changes => (
                self.crows
                    .iter()
                    .map(|r| match *r {
                        CRow::File(fi) => self.file(fi).map(|f| base(&f.path)).unwrap_or_default(),
                        CRow::Dir(d) => self.cdirs.get(d).map(|d| d.label.clone()).unwrap_or_default(),
                        CRow::Group(_) => String::new(),
                    })
                    .collect(),
                self.focus_row,
            ),
            Focus::Branches => {
                let refs = self.repo.as_ref().map(|r| &r.refs[..]).unwrap_or(&[]);
                let names = self
                    .brows
                    .iter()
                    .map(|b| match b {
                        crate::branches::BRow::Group { label, .. } => label.clone(),
                        // a remote branch shows without its remote ("main" under "origin")
                        crate::branches::BRow::Ref(ri) => refs.get(*ri).map(|r| if r.kind == crate::git::RefKind::Remote { r.name.split_once('/').map_or(r.name.clone(), |(_, n)| n.to_string()) } else { r.name.clone() }).unwrap_or_default(),
                    })
                    .collect();
                (names, self.branch_sel_index())
            }
            _ => (
                self.srch
                    .rows
                    .iter()
                    .map(|r| match *r {
                        crate::search::SRow::Dir(d) => self.srch.dirs.get(d).map(|d| d.label.clone()).unwrap_or_default(),
                        crate::search::SRow::File(f) => self.srch.files.get(f).map(|f| base(&f.path)).unwrap_or_default(),
                        crate::search::SRow::Match(f, m) => self.srch.files.get(f).and_then(|f| f.matches.get(m)).map(|m| m.preview.clone()).unwrap_or_default(),
                    })
                    .collect(),
                self.srch.sel,
            ),
        };
        let refs: Vec<&str> = names.iter().map(String::as_str).collect();
        let Some(i) = type_nav(&refs, cur, &self.type_prefix, fresh) else { return true };
        match self.focus {
            Focus::Changes => {
                self.focus_row = Some(i);
                if matches!(self.crows[i], CRow::File(_)) {
                    self.select_file_row(i, false, false);
                    self.open_row(i);
                }
                self.reveal_row(Area::Changes, i);
            }
            Focus::Branches => {
                self.select_branch_row_ex(i, false, false);
                self.reveal_row(Area::Branches, i);
            }
            _ => self.search_select(i),
        }
        self.invalidate();
        true
    }

    /// Cut (Ctrl+X) or Copy (Ctrl+C) of row `i` (with the rest of the multi-selection when it
    /// is part of one): Paste then moves or copies them.
    pub fn explorer_clip(&mut self, i: usize, cut: bool) {
        let paths: Vec<String> = self.ex.targets(i).into_iter().map(|r| r.path).collect();
        if !paths.is_empty() {
            self.ex.clip = Some((paths, cut));
            self.invalidate();
        }
    }

    /// Paste (Ctrl+V) onto row `i` (usize::MAX: the root): copies or moves what was copied or
    /// cut into that folder, or a file's folder. Like VS Code, pasting onto a copied item
    /// itself puts the copies next to it.
    pub fn explorer_paste(&mut self, i: usize) {
        let Some((srcs, cut)) = self.ex.clip.clone() else { return };
        let dir = match self.ex.rows.get(i) {
            Some(r) if srcs.contains(&r.path) => parent_of(&r.path).to_string(),
            _ => self.explorer_dir_of(i),
        };
        self.explorer_transfer(srcs, dir, !cut);
    }

    /// Copies (`copy`) or moves `srcs` into folder `dir` ("" the root). A copy onto a name that
    /// exists gets VS Code's "name copy.ext" naming; a move onto one asks to replace it. Moved
    /// files keep their open tabs, like Rename. What was pasted or moved is selected after.
    fn explorer_transfer(&mut self, srcs: Vec<String>, dir: String, copy: bool) {
        let Some(root) = self.folder() else { return };
        let (srcs, gone): (Vec<String>, Vec<String>) = srcs.into_iter().partition(|s| std::fs::symlink_metadata(root.join(s)).is_ok());
        if !gone.is_empty() {
            if let Some((list, _)) = &mut self.ex.clip {
                list.retain(|p| !gone.contains(p));
                if list.is_empty() {
                    self.ex.clip = None;
                }
            }
            if srcs.is_empty() {
                return self.error(format!("'{}' no longer exists.", gone[0]));
            }
        }
        if let Some(s) = srcs.iter().find(|s| is_under(&dir, s)) {
            return self.error(format!("Unable to {} '{}': the destination folder is a subfolder of the source folder.", if copy { "paste" } else { "move" }, short_name(s)));
        }
        if copy {
            // names given to earlier copies of this paste are taken too (they're copied later)
            let mut taken: HashSet<String> = HashSet::new();
            let mut jobs = Vec::new();
            for s in &srcs {
                let from = root.join(s);
                let is_dir = from.is_dir();
                let mut name = short_name(s).to_string();
                while taken.contains(&name.to_lowercase()) || std::fs::symlink_metadata(root.join(join(&dir, &name))).is_ok() {
                    name = copy_name(&name, is_dir);
                }
                taken.insert(name.to_lowercase());
                let to = join(&dir, &name);
                jobs.push((from, root.join(&to), to));
            }
            // a large folder takes a while: copied off the UI thread, the Explorer shows it after
            let (tx, hwnd) = (self.tx.clone(), self.hwnd as isize);
            std::thread::spawn(move || {
                let mut done = Vec::new();
                let mut err = None;
                for (from, target, to) in jobs {
                    match copy_all(&from, &target, 0) {
                        Ok(()) => done.push(to),
                        Err(e) => {
                            err = Some(format!("Unable to paste '{to}': {e}"));
                            break;
                        }
                    }
                }
                let then: Then = Box::new(move |a: &mut App| {
                    a.explorer_reveal_all(&done);
                    if let Some(e) = err {
                        a.error(e);
                    }
                });
                let _ = tx.send(JobResult::Op { title: String::new(), root: None, result: Ok(String::new()), then: Some(then), on_err: None });
                post(hwnd);
            });
            return;
        }
        // the ones already in that folder stay where they are
        let moves: Vec<(String, String)> = srcs.iter().filter(|s| parent_of(s) != dir).map(|s| (s.clone(), join(&dir, short_name(s)))).collect();
        if moves.is_empty() {
            return;
        }
        let mut names = HashSet::new();
        if let Some((s, _)) = moves.iter().find(|(_, to)| !names.insert(to.to_lowercase())) {
            return self.error(format!("Unable to move '{s}': another file or folder with the name '{}' is moved into the destination folder too.", short_name(s)));
        }
        let clash: Vec<String> = moves.iter().filter(|(_, to)| std::fs::symlink_metadata(root.join(to)).is_ok()).map(|(_, to)| to.clone()).collect();
        if clash.is_empty() {
            return self.explorer_moved(moves);
        }
        let (msg, detail) = match clash.len() {
            1 => (
                format!("A file or folder with the name '{}' already exists in the destination folder. Do you want to replace it?", short_name(&clash[0])),
                "The file or folder there is moved to the Recycle Bin.".to_string(),
            ),
            n => (format!("{n} files or folders with the same names already exist in the destination folder. Do you want to replace them?"), format!("{}\n\nThe files and folders there are moved to the Recycle Bin.", path_list(&clash))),
        };
        self.confirm(&msg, &detail, &["Replace"], move |a, _| {
            let Some(root) = a.folder() else { return };
            if let Some(to) = clash.iter().find(|to| !recycle(&root.join(to))) {
                return a.error(format!("Unable to replace '{to}'."));
            }
            a.explorer_moved(moves);
        });
    }

    /// Moves each `(src, to)` (the folder `to` goes into exists); open tabs follow them.
    fn explorer_moved(&mut self, moves: Vec<(String, String)>) {
        let Some(root) = self.folder() else { return };
        let mut done = Vec::new();
        let mut err = None;
        for (src, to) in &moves {
            if let Err(e) = std::fs::rename(root.join(src), root.join(to)) {
                err = Some(format!("Unable to move '{src}': {e}"));
                break;
            }
            if let Some((list, _)) = &mut self.ex.clip {
                list.retain(|p| p != src);
                if list.is_empty() {
                    self.ex.clip = None;
                }
            }
            self.ex.open = self.ex.open.iter().map(|p| rebase_path(p, src, to).unwrap_or_else(|| p.clone())).collect();
            self.renamed_in_tabs(src, to);
            done.push(to.clone());
        }
        self.explorer_reveal_all(&done);
        self.refresh();
        if let Some(e) = err {
            self.error(e);
        }
    }

    /// The mouse went down on row `i`: it may be dragged onto a folder, with the rest of the
    /// multi-selection when it is part of one.
    pub fn explorer_drag_start(&mut self, i: usize, x: i32, y: i32) {
        self.ex.drag_src = self.ex.targets(i).into_iter().map(|r| r.path).collect();
        self.ex.drop_dir = None;
        self.ex.dragging = false;
        self.ex.pending_click = None;
        if !self.ex.drag_src.is_empty() {
            self.drag = Some(Drag::Explorer(x, y));
        }
    }

    /// Dragging rows: finds the folder under the mouse they would move into (a file row stands
    /// for its folder, the space below the rows for the root), scrolling at the list's edges.
    pub fn explorer_drag(&mut self, sx: i32, sy: i32, x: i32, y: i32) {
        if self.ex.drag_src.is_empty() {
            return;
        }
        if !self.ex.dragging {
            if (x - sx).abs().max((y - sy).abs()) < self.s(6) {
                return;
            }
            self.ex.dragging = true;
            self.hide_tip();
        }
        let r = self.l.explorer;
        let rh22 = self.s(22);
        if y < r.top + self.s(8) {
            self.scroll_by(Area::Explorer, -rh22);
        } else if y > r.bottom - self.s(8) {
            self.scroll_by(Area::Explorer, rh22);
        }
        let inside = x >= r.left && x < r.right && y >= r.top && y < r.bottom;
        let k = (y - r.top + self.scroll[Area::Explorer as usize]).max(0) / rh22;
        let target = match self.ex.rows.get(k as usize) {
            _ if !inside => None,
            Some(row) if row.dir => Some(row.path.clone()),
            Some(row) => Some(row.path.rsplit_once('/').map(|(p, _)| p.to_string()).unwrap_or_default()),
            None => Some(String::new()),
        };
        // the folder they are all in, the rows themselves and the folders inside them are no
        // place to move them to
        let src = &self.ex.drag_src;
        let target = target.filter(|t| !src.iter().all(|s| parent_of(s) == t) && !src.iter().any(|s| is_under(t, s)));
        if target != self.ex.drop_dir {
            self.ex.drop_dir = target;
            self.invalidate();
        }
    }

    /// The mouse button went up after a drag: moves the rows into the folder under the mouse,
    /// after asking like VS Code's `explorer.confirmDragAndDrop`; with Ctrl held they are
    /// copied. Without a drag, a plain click on a row of the multi-selection selects it alone.
    pub fn explorer_drop(&mut self) {
        let (src, dir) = (std::mem::take(&mut self.ex.drag_src), self.ex.drop_dir.take());
        let dragging = std::mem::take(&mut self.ex.dragging);
        let click = self.ex.pending_click.take();
        self.invalidate();
        if !dragging {
            if let Some(i) = click {
                self.explorer_activate(i, false);
            }
            return;
        }
        let Some(dir) = dir.filter(|_| !src.is_empty()) else { return };
        if crate::key_down(windows_sys::Win32::UI::Input::KeyboardAndMouse::VK_CONTROL) {
            return self.explorer_transfer(src, dir, true);
        }
        let into = if dir.is_empty() { self.folder().and_then(|f| f.file_name().map(|n| n.to_string_lossy().into_owned())).unwrap_or_default() } else { short_name(&dir).to_string() };
        let (msg, detail) = match src.len() {
            1 => (format!("Are you sure you want to move '{}' into '{into}'?", short_name(&src[0])), String::new()),
            n => (format!("Are you sure you want to move the following {n} files and folders into '{into}'?"), path_list(&src)),
        };
        self.confirm(&msg, &detail, &["Move"], move |a, _| a.explorer_transfer(src, dir, false));
    }

    /// "Find in Folder..." (Shift+Alt+F) of row `i`: the Search view, limited to that folder
    /// (a file's folder).
    pub fn explorer_find_in_folder(&mut self, i: usize) {
        let dir = self.explorer_dir_of(i);
        self.search_in_folder(&dir);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_text_encodings_and_rejects_binary() {
        assert_eq!(decode_text(b"\xEF\xBB\xBFhi\r\nthere").as_deref(), Some("hi\r\nthere"));
        assert_eq!(decode_text(&[0xFF, 0xFE, b'h', 0, b'i', 0]).as_deref(), Some("hi"));
        assert_eq!(decode_text(&[0xFE, 0xFF, 0, b'h', 0, b'i']).as_deref(), Some("hi"));
        assert_eq!(decode_text(&[b'a', 0, b'b']), None);
    }

    #[test]
    fn line_endings_follow_the_majority() {
        assert_eq!(split_lines("a\r\nb\r\nc"), (vec!["a".to_string(), "b".into(), "c".into()], true));
        // one stray CRLF doesn't make an LF file CRLF
        assert_eq!(split_lines("a\nb\r\nc\nd\n"), (vec!["a".to_string(), "b".into(), "c".into(), "d".into(), "".into()], false));
        // a lone '\r' is a line break too (old Mac files), and counts for CRLF like in VS Code
        assert_eq!(split_lines("a\r\r\nb\r"), (vec!["a".to_string(), "".into(), "b".into(), "".into()], true));
        assert_eq!(split_lines("a\rb\rc"), (vec!["a".to_string(), "b".into(), "c".into()], true));
        assert_eq!(split_lines("a\rb\nc\nd"), (vec!["a".to_string(), "b".into(), "c".into(), "d".into()], false));
        assert_eq!(split_lines(""), (vec![String::new()], false));
        let ends: Vec<&str> = lines_with_ends("x\r\ny\rz\n").map(|(_, e)| e).collect();
        assert_eq!(ends, ["\r\n", "\r", "\n", ""]);
    }

    #[test]
    fn lists_folders_first_and_expands_open_ones() {
        let dir = std::env::temp_dir().join(format!("devdeck-ex-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src/inner")).unwrap();
        std::fs::create_dir_all(dir.join(".git")).unwrap();
        for f in ["b.txt", "A.md", "src/main.rs", "src/inner/x.rs"] {
            std::fs::write(dir.join(f), "x").unwrap();
        }
        let rows = build_rows(&dir, &HashSet::new());
        let names: Vec<&str> = rows.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, ["src", "A.md", "b.txt"]);
        let open: HashSet<String> = ["src".to_string(), "src/inner".to_string()].into();
        let rows = build_rows(&dir, &open);
        let paths: Vec<(&str, u8)> = rows.iter().map(|r| (r.path.as_str(), r.depth)).collect();
        assert_eq!(paths, [("src", 0), ("src/inner", 1), ("src/inner/x.rs", 2), ("src/main.rs", 1), ("A.md", 0), ("b.txt", 0)]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn validates_new_names() {
        assert_eq!(validate_name(" src\\a.rs ", true).as_deref(), Ok("src/a.rs"));
        assert!(validate_name("src/a.rs", false).is_err());
        assert!(validate_name("", true).is_err());
        assert!(validate_name("a/../b", true).is_err());
        assert!(validate_name("what?.txt", false).is_err());
        assert!(validate_name("COM\u{B9}.txt", false).is_err());
        assert!(validate_name("lpt3", false).is_err());
        assert!(validate_name("COM10", false).is_ok());
        assert!(validate_name("name.", false).is_err());
        assert!(validate_name("nul.txt", false).is_err());
        assert!(validate_name("COM1", false).is_err());
        assert!(validate_name("COMMON.md", false).is_ok());
        assert!(validate_name(".GIT", false).is_err());
        assert_eq!(rebase_path("src/a/b.rs", "src/a", "lib"), Some("lib/b.rs".into()));
        assert_eq!(rebase_path("src/ab.rs", "src/a", "lib"), None);
        assert_eq!(rebase_path("src/a", "src/a", "lib"), Some("lib".into()));
        assert_eq!(rebase_path("src/a/b.rs", "src/a", ""), Some("b.rs".into()));
    }

    #[test]
    fn compacts_single_folder_chains() {
        let dir = std::env::temp_dir().join(format!("devdeck-ex-compact-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src/a/b")).unwrap();
        std::fs::create_dir_all(dir.join("lib/x")).unwrap();
        std::fs::create_dir_all(dir.join("empty")).unwrap();
        std::fs::write(dir.join("src/a/b/m.rs"), "x").unwrap();
        std::fs::write(dir.join("lib/top.rs"), "x").unwrap();
        let rows = build_rows(&dir, &HashSet::new());
        let got: Vec<(&str, &str)> = rows.iter().map(|r| (r.name.as_str(), r.path.as_str())).collect();
        assert_eq!(got, [("empty", "empty"), ("lib", "lib"), ("src/a/b", "src/a/b")]);
        // expanded by the deepest folder
        let open: HashSet<String> = ["src/a/b".to_string(), "lib".to_string()].into();
        let rows = build_rows(&dir, &open);
        let got: Vec<(&str, u8)> = rows.iter().map(|r| (r.name.as_str(), r.depth)).collect();
        assert_eq!(got, [("empty", 0), ("lib", 0), ("x", 1), ("top.rs", 1), ("src/a/b", 0), ("m.rs", 1)]);
        let c = rows.iter().find(|r| r.name == "src/a/b").unwrap();
        assert_eq!(c.parent(), None);
        assert!(c.covers("src") && c.covers("src/a") && c.covers("src/a/b") && !c.covers("src/a/b/m.rs"));
        let x = rows.iter().find(|r| r.name == "x").unwrap();
        assert_eq!(x.parent(), Some("lib"));
        let ex = Explorer { rows, sel: Some("src/a".into()), ..Default::default() };
        assert_eq!(ex.sel_index(), Some(4));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn type_to_navigate() {
        let names = ["src", "Cargo.toml", "build.rs", "CHANGELOG.md", "README.md"];
        // a first letter starts after the focused row and wraps around
        assert_eq!(type_nav(&names, Some(1), "c", true), Some(3));
        assert_eq!(type_nav(&names, Some(3), "c", true), Some(1));
        // more letters keep a row that still matches
        assert_eq!(type_nav(&names, Some(1), "ca", false), Some(1));
        assert_eq!(type_nav(&names, Some(1), "ch", false), Some(3));
        assert_eq!(type_nav(&names, None, "r", true), Some(4));
        assert_eq!(type_nav(&names, Some(0), "z", true), None);
    }

    #[test]
    fn names_pasted_copies_like_vs_code() {
        assert_eq!(copy_name("a.txt", false), "a copy.txt");
        assert_eq!(copy_name("a copy.txt", false), "a copy 2.txt");
        assert_eq!(copy_name("a copy 9.txt", false), "a copy 10.txt");
        assert_eq!(copy_name("a.b.txt", false), "a.b copy.txt");
        assert_eq!(copy_name(".gitignore", false), ".gitignore copy");
        assert_eq!(copy_name("src.old", true), "src.old copy");
        assert_eq!(copy_name("copy", false), "copy copy");
        assert_eq!(copy_name("a copyx", false), "a copyx copy");
    }

    #[test]
    fn copies_folders_recursively() {
        let dir = std::env::temp_dir().join(format!("devdeck-ex-copy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("a/b")).unwrap();
        std::fs::write(dir.join("a/b/f.txt"), "hi").unwrap();
        copy_all(&dir.join("a"), &dir.join("a copy"), 0).unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("a copy/b/f.txt")).unwrap(), "hi");
        // an existing target is not overwritten
        assert!(copy_all(&dir.join("a"), &dir.join("a copy"), 0).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn multi_selection_like_vs_code() {
        let row = |path: &str, depth: u8, dir: bool| ERow { path: path.into(), name: short_name(path).into(), depth, dir };
        let rows = vec![row("src", 0, true), row("src/a.rs", 1, false), row("src/b.rs", 1, false), row("A.md", 0, false), row("b.txt", 0, false)];
        let mut ex = Explorer { rows, ..Default::default() };
        let sel = |ex: &Explorer| (0..ex.rows.len()).filter(|&i| ex.is_selected(i)).collect::<Vec<_>>();
        ex.select(1, false, false);
        assert_eq!(sel(&ex), [1]);
        // Ctrl adds a row and keeps the one selected before
        ex.select(3, true, false);
        assert_eq!(sel(&ex), [1, 3]);
        assert_eq!(ex.sel_index(), Some(3));
        // Ctrl again takes it out
        ex.select(3, true, false);
        assert_eq!(sel(&ex), [1]);
        // Shift selects the range from the anchor (the last Ctrl-clicked row)
        ex.select(1, false, false);
        ex.select(4, false, true);
        assert_eq!(sel(&ex), [1, 2, 3, 4]);
        ex.select(0, false, true);
        assert_eq!(sel(&ex), [0, 1]);
        // a selected folder takes the rows inside it along
        let t: Vec<String> = ex.targets(1).into_iter().map(|r| r.path).collect();
        assert_eq!(t, ["src"]);
        // a row outside the multi-selection acts alone
        assert_eq!(ex.targets(4).len(), 1);
        // Ctrl+arrows move the focus and keep the selection
        ex.select(3, false, false);
        ex.focus_only(4);
        assert_eq!(sel(&ex), [3]);
        assert_eq!(ex.sel_index(), Some(4));
        ex.select_all();
        assert_eq!(sel(&ex), [0, 1, 2, 3, 4]);
        // a plain click selects the row alone
        ex.select(2, false, false);
        assert_eq!(sel(&ex), [2]);
        assert!(!ex.in_multi(2));
    }

    #[test]
    fn multi_selection_follows_rebuilt_rows() {
        let row = |path: &str, name: &str, dir: bool| ERow { path: path.into(), name: name.into(), depth: 0, dir };
        let mut ex = Explorer { rows: vec![row("src/a/b", "src/a/b", true), row("x.txt", "x.txt", false)], ..Default::default() };
        // a folder compacted into a row stands for it; paths no longer shown are dropped
        ex.multi = ["src/a".to_string(), "x.txt".to_string(), "gone.txt".to_string()].into();
        ex.retain_multi();
        let mut m: Vec<&str> = ex.multi.iter().map(String::as_str).collect();
        m.sort();
        assert_eq!(m, ["src/a/b", "x.txt"]);
    }

    #[test]
    fn lists_paths_for_dialogs() {
        let paths: Vec<String> = (0..12).map(|i| format!("f{i}")).collect();
        assert_eq!(path_list(&paths[..2]), "f0\nf1");
        assert!(path_list(&paths).ends_with("f9\n...and 2 more"));
        assert_eq!(parent_of("a/b/c"), "a/b");
        assert_eq!(parent_of("c"), "");
    }

    #[test]
    fn ignored_covers_children() {
        let mut ex = Explorer::default();
        ex.ignored.insert("target".into());
        assert!(ex.is_ignored("target"));
        assert!(ex.is_ignored("target/release/x.exe"));
        assert!(!ex.is_ignored("src/target.rs"));
    }
}
