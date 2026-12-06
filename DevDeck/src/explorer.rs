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
    /// Selected row, by path.
    pub sel: Option<String>,
    /// Ignored paths from `git ls-files --ignored --directory` (folders without the trailing '/').
    pub ignored: HashSet<String>,
    /// Git status of changed files: (kind, letter).
    pub deco: HashMap<String, (Kind, char)>,
    /// Folders that contain changes, with the kind used for their color.
    pub dir_deco: HashMap<String, Kind>,
    /// Copied (false) or cut (true) file or folder that Paste puts into a folder.
    pub clip: Option<(String, bool)>,
    /// A row being dragged, and the folder it would move into ("" the root, None no valid
    /// folder under the mouse); `dragging` once the mouse moved far enough.
    pub drag_src: Option<String>,
    pub drop_dir: Option<String>,
    dragging: bool,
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
        matches!(&self.clip, Some((p, true)) if p == path)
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
                deco.insert(f.path.clone(), (f.kind, f.letter()));
                let mut p = f.path.as_str();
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
        self.clamp_scroll(Area::Explorer);
        self.invalidate();
    }

    pub fn explorer_select(&mut self, i: usize) {
        if let Some(r) = self.ex.rows.get(i) {
            self.ex.sel = Some(r.path.clone());
            self.focus = Focus::Explorer;
        }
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

    /// Context menu of Explorer row `i` (usize::MAX: empty space).
    pub fn explorer_menu(&mut self, i: usize, m: &mut Menu) -> Vec<MenuItem> {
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
                let change = self.status().and_then(|s| {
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
        self.rebuild_explorer();
        if let Some(i) = self.ex.sel_index() {
            self.reveal_row(Area::Explorer, i);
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
        let p = match self.tabs.get(i).map(|_| self.tab_view(i)) {
            Some(MainView::Diff(d)) => d.path.clone(),
            Some(MainView::File(f)) => f.path.clone(),
            _ => return None,
        };
        (!p.is_empty() && self.folder()?.join(&p).is_file()).then_some(p)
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

    /// Points the file tabs under `old` to `new` (unsaved edits are kept).
    fn renamed_in_tabs(&mut self, old: &str, new: &str) {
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
        self.invalidate();
    }

    /// "Delete" (Del) of row `i`: moves it to the Recycle Bin after a confirmation and
    /// closes its tabs.
    pub fn explorer_delete(&mut self, i: usize) {
        let Some(r) = self.ex.rows.get(i).cloned() else { return };
        let name = short_name(&r.path);
        let message = if r.dir { format!("Are you sure you want to delete '{name}' and its contents?") } else { format!("Are you sure you want to delete '{name}'?") };
        // like VS Code, unsaved edits of the files deleted are mentioned (their tabs stay open)
        let unsaved = (0..self.tabs.len()).filter(|&k| self.tab_dirty(k) && self.tabs[k].key.strip_prefix("file:").is_some_and(|p| rebase_path(p, &r.path, "").is_some())).count();
        let restore = if r.dir { "You can restore this folder from the Recycle Bin." } else { "You can restore this file from the Recycle Bin." };
        let detail = match unsaved {
            0 => restore.to_string(),
            1 => format!("{restore} You are deleting a file with unsaved changes. Its tab keeps them."),
            n => format!("{restore} You are deleting {n} files with unsaved changes. Their tabs keep them."),
        };
        let detail = detail.as_str();
        self.confirm(&message, detail, &["Move to Recycle Bin"], move |a, _| {
            let Some(root) = a.folder() else { return };
            let abs = root.join(&r.path);
            if recycle(&abs) {
                return a.explorer_deleted(i, &r.path);
            }
            // the dialog promised the Recycle Bin: deleting for good needs its own yes
            a.confirm("Failed to delete using the Recycle Bin. Do you want to permanently delete instead?", &format!("'{}' can't be restored after this.", r.path), &["Delete Permanently"], move |a, _| {
                if !delete_permanently(&abs) {
                    return a.error(format!("Unable to delete '{}'.", r.path));
                }
                a.explorer_deleted(i, &r.path);
            });
        });
    }

    /// After deleting `path` (row `i`): closes its tabs and selects the row that takes its place.
    fn explorer_deleted(&mut self, i: usize, path: &str) {
        // close the tabs of the deleted files; ones with unsaved changes stay open (saving
        // creates the file again), like VS Code
        for k in (0..self.tabs.len()).rev() {
            let gone = self.tabs[k].key.strip_prefix("file:").is_some_and(|p| rebase_path(p, path, "").is_some());
            if gone && !self.tab_dirty(k) {
                self.close_tab_now(k);
            }
        }
        let prefix = format!("{path}/");
        self.ex.open.retain(|p| p != path && !p.starts_with(&prefix));
        // select the row that takes its place
        let next = self.ex.rows.iter().skip(i + 1).find(|x| !x.path.starts_with(&prefix)).or_else(|| if i > 0 { self.ex.rows.get(i - 1) } else { None }).map(|x| x.path.clone());
        self.ex.sel = next;
        self.rebuild_explorer();
        self.refresh();
    }

    /// Like VS Code's `explorer.autoReveal` (on by default): when the active tab shows a file
    /// (or its changes), the Explorer, if shown, expands its folders, selects it and scrolls it
    /// into view, without taking the keyboard.
    pub fn explorer_auto_reveal(&mut self) {
        if !self.explorer_active() {
            return;
        }
        let Some(rel) = self.tabs.get(self.tab_active).and_then(|t| crate::tabs::key_path(&t.key)).map(String::from) else { return };
        if let Some(i) = self.ex.rows.iter().position(|r| r.path == rel) {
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

    /// Cut (Ctrl+X) or Copy (Ctrl+C) of row `i`: Paste then moves or copies it.
    pub fn explorer_clip(&mut self, i: usize, cut: bool) {
        if let Some(r) = self.ex.rows.get(i) {
            self.ex.clip = Some((r.path.clone(), cut));
            self.invalidate();
        }
    }

    /// Paste (Ctrl+V) onto row `i` (usize::MAX: the root): copies or moves what was copied or
    /// cut into that folder, or a file's folder. Like VS Code, pasting onto the copied item
    /// itself puts the copy next to it.
    pub fn explorer_paste(&mut self, i: usize) {
        let Some((src, cut)) = self.ex.clip.clone() else { return };
        let dir = match self.ex.rows.get(i) {
            Some(r) if r.path == src => src.rsplit_once('/').map(|(p, _)| p.to_string()).unwrap_or_default(),
            _ => self.explorer_dir_of(i),
        };
        self.explorer_transfer(src, dir, !cut);
    }

    /// Copies (`copy`) or moves `src` into folder `dir` ("" the root). A copy onto a name that
    /// exists gets VS Code's "name copy.ext" naming; a move onto one asks to replace it. Moved
    /// files keep their open tabs, like Rename.
    fn explorer_transfer(&mut self, src: String, dir: String, copy: bool) {
        let Some(root) = self.folder() else { return };
        let from = root.join(&src);
        if std::fs::symlink_metadata(&from).is_err() {
            self.ex.clip = None;
            return self.error(format!("'{src}' no longer exists."));
        }
        if rebase_path(&dir, &src, "").is_some() {
            return self.error(format!("Unable to {} '{}': the destination folder is a subfolder of the source folder.", if copy { "paste" } else { "move" }, short_name(&src)));
        }
        let is_dir = from.is_dir();
        let mut name = short_name(&src).to_string();
        if copy {
            while std::fs::symlink_metadata(root.join(join(&dir, &name))).is_ok() {
                name = copy_name(&name, is_dir);
            }
            let to = join(&dir, &name);
            let target = root.join(&to);
            // a large folder takes a while: copied off the UI thread, the Explorer shows it after
            let (tx, hwnd) = (self.tx.clone(), self.hwnd as isize);
            std::thread::spawn(move || {
                let r = copy_all(&from, &target, 0);
                let then: Then = Box::new(move |a: &mut App| match r {
                    Ok(()) => a.explorer_reveal(&to),
                    Err(e) => a.error(format!("Unable to paste '{to}': {e}")),
                });
                let _ = tx.send(JobResult::Op { title: String::new(), root: None, result: Ok(String::new()), then: Some(then), on_err: None });
                post(hwnd);
            });
            return;
        }
        let parent = src.rsplit_once('/').map(|(p, _)| p).unwrap_or("");
        if parent == dir {
            return;
        }
        let to = join(&dir, &name);
        if std::fs::symlink_metadata(root.join(&to)).is_ok() {
            let msg = format!("A file or folder with the name '{name}' already exists in the destination folder. Do you want to replace it?");
            self.confirm(&msg, "The file or folder there is moved to the Recycle Bin.", &["Replace"], move |a, _| {
                let Some(root) = a.folder() else { return };
                if !recycle(&root.join(&to)) {
                    return a.error(format!("Unable to replace '{to}'."));
                }
                a.explorer_moved(&src, &to);
            });
            return;
        }
        self.explorer_moved(&src, &to);
    }

    /// Moves `src` to `to` (the folder `to` goes into exists); open tabs follow it.
    fn explorer_moved(&mut self, src: &str, to: &str) {
        let Some(root) = self.folder() else { return };
        if let Err(e) = std::fs::rename(root.join(src), root.join(to)) {
            return self.error(format!("Unable to move '{src}': {e}"));
        }
        if self.ex.clip.as_ref().is_some_and(|(p, _)| p == src) {
            self.ex.clip = None;
        }
        self.ex.open = self.ex.open.iter().map(|p| rebase_path(p, src, to).unwrap_or_else(|| p.clone())).collect();
        self.renamed_in_tabs(src, to);
        self.explorer_reveal(to);
        self.refresh();
    }

    /// The mouse went down on row `i`: it may be dragged onto a folder.
    pub fn explorer_drag_start(&mut self, i: usize, x: i32, y: i32) {
        self.ex.drag_src = self.ex.rows.get(i).map(|r| r.path.clone());
        self.ex.drop_dir = None;
        self.ex.dragging = false;
        if self.ex.drag_src.is_some() {
            self.drag = Some(Drag::Explorer(x, y));
        }
    }

    /// Dragging a row: finds the folder under the mouse it would move into (a file row stands
    /// for its folder, the space below the rows for the root), scrolling at the list's edges.
    pub fn explorer_drag(&mut self, sx: i32, sy: i32, x: i32, y: i32) {
        let Some(src) = self.ex.drag_src.clone() else { return };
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
        // its own folder, itself and the folders inside it are no place to move it to
        let parent = src.rsplit_once('/').map(|(p, _)| p).unwrap_or("");
        let target = target.filter(|t| t != parent && rebase_path(t, &src, "").is_none());
        if target != self.ex.drop_dir {
            self.ex.drop_dir = target;
            self.invalidate();
        }
    }

    /// The mouse button went up after a drag: moves the row into the folder under the mouse,
    /// after asking like VS Code's `explorer.confirmDragAndDrop`; with Ctrl held it is copied.
    pub fn explorer_drop(&mut self) {
        let (src, dir) = (self.ex.drag_src.take(), self.ex.drop_dir.take());
        let dragging = std::mem::take(&mut self.ex.dragging);
        self.invalidate();
        let (Some(src), Some(dir), true) = (src, dir, dragging) else { return };
        if crate::key_down(windows_sys::Win32::UI::Input::KeyboardAndMouse::VK_CONTROL) {
            return self.explorer_transfer(src, dir, true);
        }
        let into = if dir.is_empty() { self.folder().and_then(|f| f.file_name().map(|n| n.to_string_lossy().into_owned())).unwrap_or_default() } else { short_name(&dir).to_string() };
        let msg = format!("Are you sure you want to move '{}' into '{into}'?", short_name(&src));
        self.confirm(&msg, "", &["Move"], move |a, _| a.explorer_transfer(src, dir, false));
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
    fn ignored_covers_children() {
        let mut ex = Explorer::default();
        ex.ignored.insert("target".into());
        assert!(ex.is_ignored("target"));
        assert!(ex.is_ignored("target/release/x.exe"));
        assert!(!ex.is_ignored("src/target.rs"));
    }
}
