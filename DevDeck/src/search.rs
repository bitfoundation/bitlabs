//! Search view, like VS Code's: Find in Files (Ctrl+Shift+F) and Replace in Files
//! (Ctrl+Shift+H). The query runs on a background thread over the open folder's files (the ones
//! Go to File lists: tracked and untracked, not ignored), with the find widget's engine (match
//! case, whole word, regular expressions). Files with unsaved changes are searched as they are
//! in their tab. Results show as a list of files and their matching lines, or as a folder tree
//! (View as Tree); Replace All (or the replace buttons of a folder, a file or a match) changes
//! the files on disk, or the text of the tabs
//! they are open in (saved when they had no unsaved changes, so one Ctrl+Z still undoes it).
//! "files to include" / "files to exclude" limit the search with glob patterns (`glob.rs`), and
//! the results follow files that change afterwards (on disk, or edited in a tab) without
//! searching everything again.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::SystemTime;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::app::*;
use crate::editor::{self, char_len, Pos};
use crate::find::{self, Range};
use crate::theme::blend_colorref;
use crate::win::{self, rect, rh, rw, xywh, Gfx, DT_LINE};

/// Matches kept over all files, like VS Code's search.maxResults.
pub const MAX_RESULTS: usize = 20000;
/// Delay between typing in the search box and the search starting.
const TYPE_DELAY_MS: u32 = 300;
/// Characters of a matching line shown in the results.
const PREVIEW_CHARS: usize = 250;

/// Search view buttons and boxes (`Hit::Search`).
pub const S_TOGGLE: u8 = 0;
pub const S_CASE: u8 = 1;
pub const S_WORD: u8 = 2;
pub const S_REGEX: u8 = 3;
pub const S_PRESERVE: u8 = 4;
pub const S_REPLACE_ALL: u8 = 5;
pub const S_FIND_INPUT: u8 = 6;
pub const S_REPLACE_INPUT: u8 = 7;
pub const S_REFRESH: u8 = 8;
pub const S_CLEAR: u8 = 9;
pub const S_COLLAPSE: u8 = 10;
/// The "..." toggle of the include / exclude boxes (VS Code's "Toggle Search Details").
pub const S_DETAILS: u8 = 11;
pub const S_INCLUDE_INPUT: u8 = 12;
pub const S_EXCLUDE_INPUT: u8 = 13;
pub const S_TREE: u8 = 14;

/// Row actions (`Hit::SearchAct`).
pub const A_REPLACE: u8 = 0;
pub const A_DISMISS: u8 = 1;

/// A match in a file.
#[derive(Clone, Debug)]
pub struct SMatch {
    pub range: Range,
    /// The text shown for it: part of its first line (leading blanks off, cut around the match).
    pub preview: String,
    /// The match inside `preview` (char columns).
    pub hl: (usize, usize),
    /// Dismissed: hidden from the results and left alone by Replace. It is kept to tell which
    /// match is which when the file changes.
    pub dismissed: bool,
}

#[derive(Clone, Debug)]
pub struct SFile {
    /// Relative to the folder, '/' separated.
    pub path: String,
    /// Every match found in the file, in order (dismissed ones too).
    pub matches: Vec<SMatch>,
    /// All of the file's matches are listed (false when the result limit cut it short).
    pub complete: bool,
}

impl SFile {
    /// The number of matches shown (not dismissed).
    pub fn shown(&self) -> usize {
        self.matches.iter().filter(|m| !m.dismissed).count()
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SRow {
    /// A folder of the tree view (index into `SearchView::dirs`).
    Dir(usize),
    File(usize),
    Match(usize, usize),
}

/// A folder row of the tree view. `label` may span several path segments when single-child
/// folders are compacted ("src/app"), like VS Code's compact folders.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SDir {
    pub path: String,
    pub label: String,
    /// Matches in the files under it.
    pub count: usize,
}

/// `path` is under folder `dir` ('/' separated, relative).
fn in_dir(path: &str, dir: &str) -> bool {
    path.len() > dir.len() && path.starts_with(dir) && path.as_bytes()[dir.len()] == b'/'
}

/// Folder tree of the result files, used to emit the tree view rows.
#[derive(Default)]
struct DirNode {
    dirs: Vec<(String, DirNode)>,
    files: Vec<usize>,
}

impl DirNode {
    fn insert(&mut self, path: &str, file: usize) {
        match path.split_once('/') {
            Some((head, rest)) => {
                let pos = match self.dirs.iter().position(|(n, _)| n == head) {
                    Some(p) => p,
                    None => {
                        self.dirs.push((head.to_string(), DirNode::default()));
                        self.dirs.len() - 1
                    }
                };
                self.dirs[pos].1.insert(rest, file);
            }
            None => self.files.push(file),
        }
    }

    fn count(&self, files: &[SFile]) -> usize {
        self.files.iter().map(|&i| files[i].shown()).sum::<usize>() + self.dirs.iter().map(|(_, d)| d.count(files)).sum::<usize>()
    }
}

/// Rows of the tree view, with their indent levels and folders: folders first (sorted,
/// compacted), then files (sorted by name), each followed by its matches unless collapsed.
/// Dismissed matches, and files with only dismissed ones, are left out.
fn tree_rows(files: &[SFile], collapsed: &HashSet<String>, collapsed_dirs: &HashSet<String>) -> (Vec<SRow>, Vec<u8>, Vec<SDir>) {
    #[allow(clippy::too_many_arguments)]
    fn emit(node: &DirNode, parent: &str, depth: u8, files: &[SFile], collapsed: &HashSet<String>, collapsed_dirs: &HashSet<String>, out: &mut (Vec<SRow>, Vec<u8>, Vec<SDir>)) {
        let mut subs: Vec<&(String, DirNode)> = node.dirs.iter().collect();
        subs.sort_by_key(|(n, _)| n.to_lowercase());
        for (name, first) in subs {
            let mut label = name.clone();
            let mut node = first;
            while node.files.is_empty() && node.dirs.len() == 1 {
                let (n, child) = &node.dirs[0];
                label.push('/');
                label.push_str(n);
                node = child;
            }
            let path = if parent.is_empty() { label.clone() } else { format!("{parent}/{label}") };
            out.2.push(SDir { path: path.clone(), label, count: node.count(files) });
            out.0.push(SRow::Dir(out.2.len() - 1));
            out.1.push(depth);
            if !collapsed_dirs.contains(&path) {
                emit(node, &path, depth.saturating_add(1), files, collapsed, collapsed_dirs, out);
            }
        }
        let mut fs = node.files.clone();
        fs.sort_by_key(|&i| files[i].path.rsplit('/').next().unwrap_or_default().to_lowercase());
        for fi in fs {
            out.0.push(SRow::File(fi));
            out.1.push(depth);
            if !collapsed.contains(&files[fi].path) {
                let before = out.0.len();
                out.0.extend(files[fi].matches.iter().enumerate().filter(|(_, m)| !m.dismissed).map(|(mi, _)| SRow::Match(fi, mi)));
                out.1.extend(std::iter::repeat_n(depth.saturating_add(1), out.0.len() - before));
            }
        }
    }
    let mut root = DirNode::default();
    for (i, f) in files.iter().enumerate().filter(|(_, f)| f.shown() > 0) {
        root.insert(&f.path, i);
    }
    let mut out = (Vec::new(), Vec::new(), Vec::new());
    emit(&root, "", 0, files, collapsed, collapsed_dirs, &mut out);
    out
}

/// The options a search ran with.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct SQuery {
    pub text: String,
    pub case: bool,
    pub word: bool,
    pub regex: bool,
    /// "files to include" / "files to exclude".
    pub include: String,
    pub exclude: String,
}

/// Results of files that changed since the search: each file's matches again (none: it no
/// longer matches, or is gone) and whether that is all of them.
pub struct SUpdate {
    gen: u64,
    files: Vec<(String, Vec<SMatch>, bool)>,
}

pub struct SearchView {
    pub query: String,
    pub replace_text: String,
    pub case: bool,
    pub word: bool,
    pub regex: bool,
    pub preserve: bool,
    /// The replace box is shown.
    pub show_replace: bool,
    pub files: Vec<SFile>,
    pub rows: Vec<SRow>,
    /// Indent level of each row in `rows`.
    pub depth: Vec<u8>,
    /// Folder rows of the tree view.
    pub dirs: Vec<SDir>,
    /// Results shown as a folder tree (`Settings::search_tree`).
    pub tree: bool,
    /// Files whose matches are hidden.
    pub collapsed: HashSet<String>,
    /// Collapsed tree folders.
    pub collapsed_dirs: HashSet<String>,
    /// Selected row.
    pub sel: Option<usize>,
    pub running: bool,
    /// The query `files` were found for (None: no search yet).
    pub done: Option<SQuery>,
    /// There were more matches than MAX_RESULTS.
    pub capped: bool,
    /// Why the regular expression is invalid.
    pub error: Option<String>,
    /// Id of the newest search; older ones stop when they see it changed.
    gen: u64,
    current: Arc<AtomicU64>,
    pub find_edit: HWND,
    pub repl_edit: HWND,
    /// The "files to include" and "files to exclude" boxes.
    pub glob_edits: [HWND; 2],
    pub include: String,
    pub exclude: String,
    /// The include / exclude boxes are shown.
    pub show_details: bool,
    /// Where the edit controls are (x, y, width, height), None while hidden: the search,
    /// replace, include and exclude boxes.
    placed: [Option<[i32; 4]>; 4],
    /// A match opened in a tab that is still loading: (view gen, range) selected when it loads.
    pub pending: Option<(u64, Range)>,
    /// The search timer runs for typing in a box (a new search), not for an edited file.
    typed: bool,
    /// When the search, or the last update of its results, started: files changed on disk
    /// since then are searched again.
    stamp: Option<SystemTime>,
    /// The text version of each file tab when it was last searched.
    vers: HashMap<String, u64>,
    /// Changed files are being searched again; `recheck`: look again when that (or the
    /// search) is done, files changed meanwhile.
    updating: bool,
    recheck: bool,
}

impl Default for SearchView {
    fn default() -> Self {
        SearchView {
            query: String::new(),
            replace_text: String::new(),
            case: false,
            word: false,
            regex: false,
            preserve: false,
            show_replace: false,
            files: Vec::new(),
            rows: Vec::new(),
            depth: Vec::new(),
            dirs: Vec::new(),
            tree: false,
            collapsed: HashSet::new(),
            collapsed_dirs: HashSet::new(),
            sel: None,
            running: false,
            done: None,
            capped: false,
            error: None,
            gen: 0,
            current: Arc::new(AtomicU64::new(0)),
            find_edit: null_mut(),
            repl_edit: null_mut(),
            glob_edits: [null_mut(); 2],
            include: String::new(),
            exclude: String::new(),
            show_details: false,
            placed: [None; 4],
            pending: None,
            typed: false,
            stamp: None,
            vers: HashMap::new(),
            updating: false,
            recheck: false,
        }
    }
}

impl SearchView {
    fn match_count(&self) -> usize {
        self.files.iter().map(|f| f.shown()).sum()
    }

    fn rebuild_rows(&mut self) {
        if self.tree {
            (self.rows, self.depth, self.dirs) = tree_rows(&self.files, &self.collapsed, &self.collapsed_dirs);
        } else {
            self.rows.clear();
            self.depth.clear();
            self.dirs.clear();
            for (fi, f) in self.files.iter().enumerate() {
                if f.shown() == 0 {
                    continue;
                }
                self.rows.push(SRow::File(fi));
                self.depth.push(0);
                if !self.collapsed.contains(&f.path) {
                    let before = self.rows.len();
                    self.rows.extend(f.matches.iter().enumerate().filter(|(_, m)| !m.dismissed).map(|(mi, _)| SRow::Match(fi, mi)));
                    self.depth.extend(std::iter::repeat_n(1, self.rows.len() - before));
                }
            }
        }
        if let Some(s) = self.sel {
            self.sel = if self.rows.is_empty() { None } else { Some(s.min(self.rows.len() - 1)) };
        }
    }

    fn query(&self) -> SQuery {
        SQuery { text: self.query.clone(), case: self.case, word: self.word, regex: self.regex, include: self.include.clone(), exclude: self.exclude.clone() }
    }

    /// The edit control of box `k` (0 search, 1 replace, 2 include, 3 exclude).
    pub(crate) fn edit(&self, k: usize) -> HWND {
        match k {
            0 => self.find_edit,
            1 => self.repl_edit,
            _ => self.glob_edits[(k - 2).min(1)],
        }
    }
}

/// Dismissed matches stay dismissed when a file's matches are found again after it changed:
/// old and new matches are paired up in order by their line's text and the matched text, so
/// matches added or removed elsewhere in the file don't shift them (with as many matches as
/// before, an unpaired one takes the flag of the one at its place).
fn carry_dismissed(old: &[SMatch], new: &mut [SMatch]) {
    if !old.iter().any(|m| m.dismissed) {
        return;
    }
    let same_count = old.len() == new.len();
    let mut k = 0;
    for (i, m) in new.iter_mut().enumerate() {
        match old[k.min(old.len())..].iter().position(|o| o.preview == m.preview && o.hl == m.hl) {
            Some(off) => {
                m.dismissed = old[k + off].dismissed;
                k += off + 1;
            }
            None if same_count => m.dismissed = old[i].dismissed,
            None => {}
        }
    }
}

/// The preview of a match starting at `start` in `line` and ending at char column `end` of it
/// (the line's end for a match that goes on to the next lines).
fn preview(line: &str, start: usize, end: usize) -> (String, (usize, usize)) {
    let chars: Vec<char> = line.chars().collect();
    let lead = chars.iter().take_while(|c| c.is_whitespace()).count();
    // a match far into the line: some text before it stays, the rest is cut
    let from = if start > 40 { (start - 25).max(lead) } else { lead.min(start) };
    let to = chars.len().min(from + PREVIEW_CHARS).max(start.min(chars.len()));
    let mut s = String::new();
    let mut off = 0;
    if from > lead {
        s.push('\u{2026}');
        off = 1;
    }
    s.extend(chars[from..to].iter().map(|&c| if c == '\t' { ' ' } else { c }));
    let hs = start.saturating_sub(from) + off;
    let he = end.min(to).saturating_sub(from) + off;
    (s, (hs, he.max(hs)))
}

/// The matches of `q` in `lines`, at most `limit`; the flag tells whether there were more.
fn file_matches(search: &mut find::Search, lines: &[String], limit: usize) -> (Vec<SMatch>, bool) {
    let (ranges, capped) = search.all(lines, None, limit);
    let v = ranges
        .into_iter()
        .map(|(a, b)| {
            let line = &lines[a.0];
            let end = if b.0 == a.0 { b.1 } else { char_len(line) };
            let (preview, hl) = preview(line, a.1, end);
            SMatch { range: (a, b), preview, hl, dismissed: false }
        })
        .collect();
    (v, capped)
}

/// Reads a file as lines for searching; None for binary, unreadable or too large files.
fn read_lines(root: &Path, rel: &str) -> Option<Vec<String>> {
    let p = root.join(rel);
    let meta = std::fs::metadata(&p).ok()?;
    if !meta.is_file() || meta.len() > crate::explorer::MAX_VIEW_BYTES {
        return None;
    }
    let bytes = std::fs::read(&p).ok()?;
    let (text, _, _) = editor::decode(&bytes)?;
    Some(crate::explorer::split_lines(&text).0)
}

/// Runs a search on the folder's files with a few threads; stops early when `current` no longer
/// holds `gen` (a newer search started).
fn run(root: &Path, repo: bool, q: &SQuery, buffers: &HashMap<String, Vec<String>>, gen: u64, current: &AtomicU64) -> (Vec<SFile>, bool) {
    let filter = crate::glob::Filter::new(&q.include, &q.exclude);
    let mut files = crate::quickopen::list_files(root, repo);
    files.retain(|p| filter.keeps(p));
    let next = AtomicUsize::new(0);
    let total = AtomicUsize::new(0);
    let capped = std::sync::atomic::AtomicBool::new(false);
    let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).clamp(1, 8);
    let mut found: Vec<(usize, SFile)> = std::thread::scope(|sc| {
        let workers: Vec<_> = (0..threads)
            .map(|_| {
                sc.spawn(|| {
                    let mut out = Vec::new();
                    let Ok(Some(mut search)) = find::Search::new(&q.text, q.case, q.word, q.regex) else { return out };
                    loop {
                        if current.load(Ordering::Relaxed) != gen || capped.load(Ordering::Relaxed) {
                            break;
                        }
                        let i = next.fetch_add(1, Ordering::Relaxed);
                        let Some(rel) = files.get(i) else { break };
                        let owned;
                        let lines = match buffers.get(rel) {
                            Some(l) => l,
                            None => match read_lines(root, rel) {
                                Some(l) => {
                                    owned = l;
                                    &owned
                                }
                                None => continue,
                            },
                        };
                        // with no room left, the file is still searched (up to its first match) to
                        // tell whether a match is left out
                        let left = MAX_RESULTS.saturating_sub(total.load(Ordering::Relaxed));
                        let (matches, more) = file_matches(&mut search, lines, left);
                        if more {
                            capped.store(true, Ordering::Relaxed);
                        }
                        if !matches.is_empty() {
                            total.fetch_add(matches.len(), Ordering::Relaxed);
                            out.push((i, SFile { path: rel.clone(), matches, complete: !more }));
                        }
                    }
                    out
                })
            })
            .collect();
        workers.into_iter().flat_map(|w| w.join().unwrap_or_default()).collect()
    });
    found.sort_by_key(|(i, _)| *i);
    // the threads may together have gone a little over the limit (matches are only left out then)
    let mut capped = capped.into_inner();
    let mut left = MAX_RESULTS;
    let mut out = Vec::new();
    for (_, mut f) in found {
        if f.matches.len() > left {
            capped = true;
            f.matches.truncate(left);
            f.complete = false;
        }
        if f.matches.is_empty() {
            break;
        }
        left -= f.matches.len();
        out.push(f);
    }
    (out, capped)
}

/// The files the search would list at or under `paths`: tracked or untracked and not ignored
/// (in a folder without a repository, not in a hidden folder or node_modules). Tracked files
/// deleted from disk are listed too.
fn listed(root: &Path, repo: bool, paths: &[&str]) -> HashSet<String> {
    let mut out = HashSet::new();
    if repo {
        // in batches, so the command line stays short
        for chunk in paths.chunks(200) {
            let mut args: Vec<String> = ["ls-files", "-z", "-c", "-o", "--exclude-standard", "--"].iter().map(|s| s.to_string()).collect();
            args.extend(chunk.iter().map(|p| format!(":(literal){p}")));
            let a: Vec<&str> = args.iter().map(String::as_str).collect();
            out.extend(crate::git::run(root, &a, None, true).text().split('\0').filter(|s| !s.is_empty()).map(String::from));
        }
        return out;
    }
    let skip = |name: &str| name.starts_with('.') || name == "node_modules";
    let mut stack: Vec<String> = paths.iter().filter(|p| !p.split('/').rev().skip(1).any(skip)).map(|p| p.to_string()).collect();
    while let Some(p) = stack.pop() {
        match std::fs::read_dir(root.join(&p)) {
            Ok(rd) => {
                for e in rd.flatten() {
                    let name = e.file_name().to_string_lossy().into_owned();
                    if !(e.file_type().is_ok_and(|t| t.is_dir()) && skip(&name)) && out.len() < 50_000 {
                        stack.push(format!("{p}/{name}"));
                    }
                }
            }
            Err(_) if root.join(&p).is_file() => {
                out.insert(p);
            }
            Err(_) => {}
        }
    }
    out
}

/// Searches the files that changed since the search again. `names`: the paths the file
/// watcher reported (None: too many, so every file modified at `stamp` or later); `tabs`: the
/// tabs whose text changed (their unsaved text, or the file when they have none); `dirty`:
/// files searched as their tab has them, whatever happens on disk; `results`: the files with
/// matches (one that is gone, or under a folder that is, loses them).
#[allow(clippy::too_many_arguments)]
fn update(root: &Path, repo: bool, q: &SQuery, names: Option<Vec<String>>, tabs: Vec<(String, Option<Vec<String>>)>, dirty: &HashSet<String>, results: &[String], stamp: Option<SystemTime>) -> Vec<(String, Vec<SMatch>, bool)> {
    let mut out = Vec::new();
    let Ok(Some(mut search)) = find::Search::new(&q.text, q.case, q.word, q.regex) else { return out };
    let filter = crate::glob::Filter::new(&q.include, &q.exclude);
    let tab_paths: HashSet<&str> = tabs.iter().map(|(p, _)| p.as_str()).collect();
    let (mut disk, searchable): (Vec<String>, HashSet<String>) = match names {
        Some(names) => {
            let specs: Vec<&str> = names.iter().map(String::as_str).chain(tab_paths.iter().copied()).collect();
            let listed = listed(root, repo, &specs);
            let gone = results.iter().filter(|r| names.iter().any(|n| crate::explorer::is_under(r, n)));
            (listed.iter().cloned().chain(gone.cloned()).collect(), listed)
        }
        None => {
            let all: HashSet<String> = crate::quickopen::list_files(root, repo).into_iter().collect();
            let newer = |p: &&String| std::fs::metadata(root.join(p.as_str())).and_then(|m| m.modified()).map_or(true, |t| stamp.is_none_or(|s| t >= s));
            let gone = results.iter().filter(|r| !all.contains(*r));
            (all.iter().filter(newer).chain(gone).cloned().collect(), all)
        }
    };
    disk.sort_unstable();
    disk.dedup();
    let mut found = |path: String, lines: Option<Vec<String>>| {
        let (m, more) = lines.map(|l| file_matches(&mut search, &l, MAX_RESULTS)).unwrap_or_default();
        out.push((path, m, !more));
    };
    for p in disk.into_iter().filter(|p| !tab_paths.contains(p.as_str()) && !dirty.contains(p) && filter.keeps(p)) {
        let lines = read_lines(root, &p);
        found(p, lines);
    }
    for (p, text) in tabs {
        // a file the search lists (an ignored file opened from the Explorer isn't searched)
        if filter.keeps(&p) && (searchable.contains(&p) || results.contains(&p)) {
            let lines = text.or_else(|| read_lines(root, &p));
            found(p, lines);
        }
    }
    out
}

/// Subclass of the search, replace, include and exclude boxes (single-line EDIT controls,
/// `id` 5 to 8).
unsafe extern "system" fn search_edit_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM, id: usize, main: usize) -> LRESULT {
    let main = main as HWND;
    let which = id.saturating_sub(5);
    match msg {
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            let vk = wp as u16;
            if crate::altgr_char(vk) {
                return DefSubclassProc(hwnd, msg, wp, lp);
            }
            let (ctrl, shift, alt) = (crate::key_down(VK_CONTROL), crate::key_down(VK_SHIFT), crate::key_down(VK_MENU));
            if crate::with_app(main, |a| a.search_edit_key(vk, ctrl, shift, alt, which)).unwrap_or(false) {
                let mut m: MSG = std::mem::zeroed();
                PeekMessageW(&mut m, hwnd, WM_CHAR, WM_CHAR, PM_REMOVE);
                PeekMessageW(&mut m, hwnd, WM_SYSCHAR, WM_SYSCHAR, PM_REMOVE);
                return 0;
            }
        }
        // Enter, Escape, Tab, Ctrl+A, Ctrl+Enter and Ctrl+Backspace are keys, not text
        WM_CHAR if matches!(wp, 0x0D | 0x1B | 0x09 | 0x01 | 0x0A | 0x7F) => return 0,
        _ => {}
    }
    DefSubclassProc(hwnd, msg, wp, lp)
}

/// View geometry (client coordinates).
struct Geo {
    toggle: RECT,
    find_in: RECT,
    repl_in: RECT,
    repl_all: RECT,
    /// The "..." toggle of the include / exclude boxes, their labels and the boxes.
    details: RECT,
    labels: [RECT; 2],
    globs: [RECT; 2],
    msg: RECT,
    list: RECT,
    opt_w: i32,
}

impl App {
    /// The Search view is shown in the side bar.
    pub fn search_visible(&self) -> bool {
        self.st.sidebar_visible && self.st.side_view == 2 && self.panel_mode() != PanelMode::FullScreen
    }

    fn search_geo(&self) -> Geo {
        let sb = self.l.sidebar;
        let top = self.l.title.bottom;
        let left = sb.left + self.s(24);
        let right = (sb.right - self.s(12)).max(left + self.s(60));
        let ih = self.s(26);
        let find_in = rect(left, top + self.s(2), right, top + self.s(2) + ih);
        let z = rect(0, 0, 0, 0);
        let (repl_in, repl_all) = if self.srch.show_replace {
            let y = find_in.bottom + self.s(4);
            let bw = self.s(24);
            (rect(left, y, (right - bw - self.s(4)).max(left + self.s(40)), y + ih), xywh(right - bw, y + (ih - bw) / 2, bw, bw))
        } else {
            (z, z)
        };
        let below = if self.srch.show_replace { repl_in.bottom } else { find_in.bottom };
        // like VS Code, the "..." button on its own row under the boxes, then the include and
        // exclude boxes with their labels
        let details = rect(right - self.s(24), below + self.s(2), right, below + self.s(20));
        let (mut labels, mut globs) = ([z; 2], [z; 2]);
        let mut y = details.bottom;
        if self.srch.show_details {
            for k in 0..2 {
                labels[k] = rect(left, y, right, y + self.s(18));
                globs[k] = rect(left, labels[k].bottom, right, labels[k].bottom + ih);
                y = globs[k].bottom + self.s(2);
            }
        }
        let msg = rect(sb.left + self.s(20), y + self.s(2), sb.right - self.s(12), y + self.s(24));
        let list = rect(sb.left, msg.bottom + self.s(2), sb.right, sb.bottom.max(msg.bottom + self.s(2)));
        Geo { toggle: rect(sb.left + self.s(4), find_in.top, sb.left + self.s(20), below), find_in, repl_in, repl_all, details, labels, globs, msg, list, opt_w: self.s(22) }
    }

    /// The results list's rectangle (for the layout).
    pub fn search_list_rect(&self) -> RECT {
        self.search_geo().list
    }

    fn search_edits(&mut self) {
        if !self.srch.find_edit.is_null() {
            return;
        }
        let class = win::wz("EDIT");
        let empty = win::wz("");
        unsafe {
            let hinst = windows_sys::Win32::System::LibraryLoader::GetModuleHandleW(std::ptr::null());
            // VS Code's placeholders
            for (k, cue) in [(0usize, "Search"), (1, "Replace"), (2, "e.g. *.ts, src/**/include"), (3, "e.g. *.ts, src/**/exclude")] {
                let h = CreateWindowExW(0, class.as_ptr(), empty.as_ptr(), WS_CHILD | ES_AUTOHSCROLL as u32, 0, 0, 10, 10, self.hwnd, (106 + k) as HMENU, hinst, std::ptr::null());
                SetWindowSubclass(h, Some(search_edit_proc), 5 + k, self.hwnd as usize);
                crate::textbox::install(h, false);
                // the search and replace boxes take multi-line text
                if k < 2 {
                    crate::textbox::allow_newlines(h);
                }
                SendMessageW(h, WM_SETFONT, self.fonts.ui as WPARAM, 1);
                let c = win::wz(cue);
                SendMessageW(h, 0x1501 /* EM_SETCUEBANNER */, 1, c.as_ptr() as isize);
                win::set_control_theme(h, self.t.dark);
                match k {
                    0 => self.srch.find_edit = h,
                    1 => self.srch.repl_edit = h,
                    _ => self.srch.glob_edits[k - 2] = h,
                }
            }
        }
    }

    /// Where the edit controls go (x, y, width, height): the boxes' space left of their toggles.
    fn search_edit_rects(&self) -> [Option<[i32; 4]>; 4] {
        if !self.search_visible() {
            return [None; 4];
        }
        let geo = self.search_geo();
        let eh = self.s(18);
        let one = |r: RECT, n: i32| {
            let x = r.left + self.s(5);
            Some([x, r.top + (rh(&r) - eh) / 2, r.right - self.s(5) - geo.opt_w * n - x, eh])
        };
        let details = self.srch.show_details;
        [
            one(geo.find_in, 3),
            if self.srch.show_replace { one(geo.repl_in, 1) } else { None },
            if details { one(geo.globs[0], 0) } else { None },
            if details { one(geo.globs[1], 0) } else { None },
        ]
    }

    /// Moves / shows / hides the edit controls to follow the view.
    pub fn search_place(&mut self) {
        if self.srch.find_edit.is_null() {
            return;
        }
        let want = self.search_edit_rects();
        for (k, want) in want.into_iter().enumerate() {
            let h = self.srch.edit(k);
            if want == self.srch.placed[k] {
                continue;
            }
            unsafe {
                match want {
                    Some([x, y, w, hh]) => {
                        MoveWindow(h, x, y, w.max(10), hh, 1);
                        if self.srch.placed[k].is_none() {
                            ShowWindow(h, SW_SHOWNOACTIVATE);
                        }
                    }
                    None => {
                        if GetFocus() == h {
                            SetFocus(self.hwnd);
                        }
                        ShowWindow(h, SW_HIDE);
                    }
                }
            }
            self.srch.placed[k] = want;
        }
    }

    /// Puts the keyboard in box `which` (0 search, 1 replace, 2 include, 3 exclude; the
    /// search box when that one is hidden).
    pub(crate) fn search_focus_edit(&mut self, which: usize) {
        self.search_edits();
        self.search_place();
        let shown = match which {
            1 => self.srch.show_replace,
            2 | 3 => self.srch.show_details,
            _ => true,
        };
        let h = self.srch.edit(if shown { which } else { 0 });
        self.focus = Focus::Search;
        unsafe {
            if IsWindowVisible(h) != 0 {
                SetFocus(h);
                SendMessageW(h, 0x00B1 /* EM_SETSEL */, 0, -1);
            }
        }
        self.invalidate();
    }

    /// The side bar shows the Search view (activity bar, Ctrl+Shift+F); `focus`: the keyboard
    /// goes to the search box.
    pub fn show_search(&mut self, replace: bool) {
        if replace {
            self.srch.show_replace = true;
        }
        if !(self.st.sidebar_visible && self.st.side_view == 2) {
            self.st.side_view = 2;
            self.set_sidebar_visible(true);
        }
        if self.panel_mode() == PanelMode::FullScreen {
            self.set_panel_mode(PanelMode::Normal);
        }
        self.search_edits();
        self.layout();
    }

    /// Ctrl+Shift+F / Ctrl+Shift+H: shows the view, seeded with the editor's selection (one
    /// line) or the word at the caret, and puts the keyboard in the search box (the replace
    /// box for Ctrl+Shift+H when there is a query).
    pub fn find_in_files(&mut self, replace: bool) {
        self.open_search(replace, true);
    }

    /// Opens the Search view with the keyboard in its search box; `seed`: with the editor's
    /// selection or word (Ctrl+Shift+F), not for an activity bar click.
    pub fn open_search(&mut self, replace: bool, seed: bool) {
        let seed = match &self.view {
            MainView::File(f) if seed && self.focus == Focus::Main => match f.sel() {
                Some((a, b)) if a.0 == b.0 => f.selected_text(),
                Some(_) => None,
                None if f.ed.editable => crate::find::word_at(&f.lines[f.ed.cur.0], f.ed.cur.1),
                None => None,
            },
            _ => None,
        };
        self.show_search(replace);
        if let Some(s) = seed.filter(|s| !s.is_empty()) {
            let q = if self.srch.regex { find::escape_regex(&s) } else { s };
            crate::textbox::set_query_text(self.srch.find_edit, &q);
            self.srch.query = q;
            self.search_start();
        } else {
            crate::textbox::set_query_text(self.srch.find_edit, &self.srch.query.clone());
        }
        crate::textbox::set_query_text(self.srch.repl_edit, &self.srch.replace_text.clone());
        let to_replace = replace && !self.srch.query.is_empty();
        self.search_focus_edit(usize::from(to_replace));
    }

    /// "Find in Folder..." of the Explorer: the Search view with "files to include" set to
    /// folder `rel` ("./src/ui", like VS Code; the root clears it), searching right away when
    /// there is a query.
    pub fn search_in_folder(&mut self, rel: &str) {
        self.show_search(false);
        self.srch.show_details = true;
        self.srch.include = if rel.is_empty() { String::new() } else { format!("./{rel}") };
        self.layout();
        win::set_text(self.srch.glob_edits[0], &self.srch.include.clone());
        crate::textbox::set_query_text(self.srch.find_edit, &self.srch.query.clone());
        if !self.srch.query.is_empty() {
            self.search_start();
        }
        self.search_focus_edit(0);
    }

    /// Typing in the search box: searches once typing pauses.
    pub fn search_query_changed(&mut self) {
        let t = crate::textbox::query_text(self.srch.find_edit);
        if t == self.srch.query {
            return;
        }
        self.srch.query = t;
        self.srch.typed = true;
        unsafe {
            SetTimer(self.hwnd, TIMER_SEARCH, TYPE_DELAY_MS, None);
        }
    }

    /// Typing in the include / exclude boxes: searches again once typing pauses.
    pub fn search_globs_changed(&mut self) {
        let (inc, exc) = (win::get_text(self.srch.glob_edits[0]), win::get_text(self.srch.glob_edits[1]));
        if inc == self.srch.include && exc == self.srch.exclude {
            return;
        }
        self.srch.include = inc;
        self.srch.exclude = exc;
        self.srch.typed = true;
        unsafe {
            SetTimer(self.hwnd, TIMER_SEARCH, TYPE_DELAY_MS, None);
        }
    }

    /// The text of a file tab was edited: its matches are updated once typing pauses (the
    /// search's typing delay, so no timer runs without results).
    pub fn search_note_edit(&mut self) {
        if self.srch.done.is_some() || self.srch.running {
            unsafe {
                SetTimer(self.hwnd, TIMER_SEARCH, TYPE_DELAY_MS, None);
            }
        }
    }

    pub fn search_replace_changed(&mut self) {
        self.srch.replace_text = crate::textbox::query_text(self.srch.repl_edit);
        self.invalidate();
    }

    /// The typing delay passed: a new search for typing in the boxes, the edited files'
    /// matches for typing in an editor.
    pub fn search_timer(&mut self) {
        unsafe {
            KillTimer(self.hwnd, TIMER_SEARCH);
        }
        if !std::mem::take(&mut self.srch.typed) {
            self.search_files_changed();
        } else if self.srch.done.as_ref() != Some(&self.srch.query()) || self.srch.running {
            self.search_start();
        }
    }

    /// Files changed (on disk, seen by the file watcher, or edited in a tab): the results
    /// follow them, like VS Code's, by searching just those files again (in the background).
    /// Their dismissed matches stay dismissed, and the selection and scroll position stay.
    /// Nothing happens while the view has no search.
    pub fn search_files_changed(&mut self) {
        if self.srch.running || self.srch.updating {
            self.srch.recheck = true;
            return;
        }
        let Some(q) = self.srch.done.clone().filter(|q| *q == self.srch.query()) else { return };
        let Some(root) = self.folder() else { return };
        // tabs whose text changed since it was searched: their unsaved text, or the file once
        // saved (a tab opened since, without edits, is the file as searched)
        let mut tabs = Vec::new();
        let mut dirty = HashSet::new();
        for f in self.all_file_views() {
            let d = f.ed.dirty();
            if d {
                dirty.insert(f.path.clone());
            }
            let old = self.srch.vers.get(&f.path).copied();
            if old != Some(f.ed.version) && (d || old.is_some()) && !tabs.iter().any(|(p, _)| p == &f.path) {
                tabs.push((f.path.clone(), d.then(|| f.lines.clone())));
            }
        }
        self.srch.vers = self.all_file_views().into_iter().map(|f| (f.path.clone(), f.ed.version)).collect();
        // on disk: the paths the file watcher reported since the search (a file with unsaved
        // changes is searched as it is in its tab)
        let names = self.take_watched_changes();
        if names.as_ref().is_some_and(|n| n.is_empty()) && tabs.is_empty() {
            return;
        }
        let results: Vec<String> = self.srch.files.iter().map(|f| f.path.clone()).collect();
        let stamp = self.srch.stamp.replace(SystemTime::now());
        self.srch.updating = true;
        // git lists the folder's files only when the repository holds the folder
        let (gen, tx, hwnd, repo) = (self.srch.gen, self.tx.clone(), self.hwnd as isize, self.folder_in_repo());
        std::thread::spawn(move || {
            let files = update(&root, repo, &q, names, tabs, &dirty, &results, stamp);
            let _ = tx.send(JobResult::SearchUpdate(SUpdate { gen, files }));
            post(hwnd);
        });
    }

    /// Starts (or stops) listing the paths the file watcher sees change, for following them.
    fn watch_changes(&self, on: bool) {
        if let Some(w) = self.watcher.iter().find(|w| !w.git_dir) {
            if let Ok(mut c) = w.changed.lock() {
                *c = crate::watch::Changed { on, ..Default::default() };
            }
        }
    }

    /// The paths the file watcher saw change since the last call; None when it couldn't keep
    /// them all (or wasn't listing them, as after opening another folder).
    fn take_watched_changes(&self) -> Option<Vec<String>> {
        let w = self.watcher.iter().find(|w| !w.git_dir)?;
        let mut c = w.changed.lock().ok()?;
        let all = c.on && !c.overflow;
        let paths = std::mem::take(&mut c.paths);
        c.on = true;
        c.overflow = false;
        all.then(|| paths.into_iter().collect())
    }


    /// The changed files were searched again: their results replace the old ones (dismissed
    /// matches stay dismissed), new files go in at their place, and the selection stays on
    /// what it showed.
    pub fn on_search_update(&mut self, u: SUpdate) {
        if u.gen != self.srch.gen {
            return;
        }
        self.srch.updating = false;
        if !u.files.is_empty() {
            let s = &mut self.srch;
            let sel = s.sel.and_then(|i| s.rows.get(i).copied()).map(|r| match r {
                SRow::Dir(di) => (s.dirs[di].path.clone(), None, true),
                SRow::File(fi) => (s.files[fi].path.clone(), None, false),
                SRow::Match(fi, mi) => (s.files[fi].path.clone(), Some(s.files[fi].matches[mi].range), false),
            });
            for (path, mut matches, mut complete) in u.files {
                let at = s.files.iter().position(|f| f.path == path);
                if let Some(fi) = at {
                    carry_dismissed(&s.files[fi].matches, &mut matches);
                }
                let others: usize = s.files.iter().enumerate().filter(|&(k, _)| Some(k) != at).map(|(_, f)| f.matches.len()).sum();
                let room = MAX_RESULTS.saturating_sub(others);
                if matches.len() > room {
                    matches.truncate(room);
                    complete = false;
                    s.capped = true;
                }
                match at {
                    Some(fi) if matches.is_empty() => {
                        s.files.remove(fi);
                    }
                    Some(fi) => {
                        s.files[fi].matches = matches;
                        s.files[fi].complete = complete;
                    }
                    None if matches.is_empty() => {}
                    None => {
                        // the search lists files by their path, ignoring case
                        let key = path.to_lowercase();
                        let pos = s.files.partition_point(|f| f.path.to_lowercase() < key);
                        s.files.insert(pos, SFile { path, matches, complete });
                    }
                }
            }
            s.rebuild_rows();
            if let Some((p, range, dir)) = sel {
                let (files, rows, dirs) = (&s.files, &s.rows, &s.dirs);
                let same = rows.iter().position(|r| match *r {
                    SRow::Dir(di) => dir && dirs[di].path == p,
                    SRow::File(fi) => !dir && range.is_none() && files[fi].path == p,
                    SRow::Match(fi, mi) => !dir && files[fi].path == p && Some(files[fi].matches[mi].range) == range,
                });
                let file = || rows.iter().position(|r| matches!(*r, SRow::File(fi) if !dir && files[fi].path == p));
                if let Some(i) = same.or_else(file) {
                    s.sel = Some(i);
                }
            }
            self.clamp_scroll(Area::Search);
            self.invalidate();
        }
        if std::mem::take(&mut self.srch.recheck) {
            self.search_files_changed();
        }
    }

    /// Starts a search with the query and options (an empty query clears the results).
    pub fn search_start(&mut self) {
        unsafe {
            KillTimer(self.hwnd, TIMER_SEARCH);
        }
        self.srch.gen += 1;
        let gen = self.srch.gen;
        self.srch.current.store(gen, Ordering::Relaxed);
        let q = self.srch.query();
        self.srch.error = None;
        // an update of the old results is dropped when it arrives
        self.srch.typed = false;
        self.srch.updating = false;
        self.srch.recheck = false;
        let root = self.folder();
        if q.text.is_empty() || root.is_none() {
            self.srch.running = false;
            self.srch.done = None;
            self.srch.files.clear();
            self.srch.capped = false;
            self.srch.sel = None;
            self.srch.rebuild_rows();
            self.watch_changes(false);
            self.invalidate();
            return;
        }
        if let Err(e) = find::Search::new(&q.text, q.case, q.word, q.regex) {
            self.srch.running = false;
            self.srch.error = Some(e);
            self.srch.done = None;
            self.srch.files.clear();
            self.srch.rebuild_rows();
            self.watch_changes(false);
            self.invalidate();
            return;
        }
        let root = root.unwrap();
        // files with unsaved changes are searched as they are in their tab
        let buffers: HashMap<String, Vec<String>> = self.all_file_views().into_iter().filter(|f| f.ed.dirty()).map(|f| (f.path.clone(), f.lines.clone())).collect();
        // what the search sees, for following the files that change after it
        self.srch.vers = self.all_file_views().into_iter().map(|f| (f.path.clone(), f.ed.version)).collect();
        self.srch.stamp = Some(SystemTime::now());
        self.watch_changes(true);
        self.srch.running = true;
        let (tx, hwnd, repo, current) = (self.tx.clone(), self.hwnd as isize, self.folder_in_repo(), self.srch.current.clone());
        std::thread::spawn(move || {
            let (files, capped) = run(&root, repo, &q, &buffers, gen, &current);
            if current.load(Ordering::Relaxed) == gen {
                let _ = tx.send(JobResult::Search { gen, query: q, files, capped });
                post(hwnd);
            }
        });
        self.invalidate();
    }

    pub fn on_search_done(&mut self, gen: u64, query: SQuery, files: Vec<SFile>, capped: bool) {
        if gen != self.srch.gen {
            return;
        }
        self.srch.running = false;
        self.srch.done = Some(query);
        self.srch.files = files;
        self.srch.capped = capped;
        self.srch.sel = None;
        self.scroll[Area::Search as usize] = 0;
        self.srch.rebuild_rows();
        self.clamp_scroll(Area::Search);
        self.invalidate();
        // files changed while it ran
        if std::mem::take(&mut self.srch.recheck) {
            self.search_files_changed();
        }
    }

    pub fn search_clear(&mut self) {
        self.srch.query.clear();
        win::set_text(self.srch.find_edit, "");
        self.search_start();
    }

    fn search_toggle(&mut self, what: u8) {
        match what {
            S_CASE => self.srch.case = !self.srch.case,
            S_WORD => self.srch.word = !self.srch.word,
            S_REGEX => self.srch.regex = !self.srch.regex,
            S_PRESERVE => {
                self.srch.preserve = !self.srch.preserve;
                self.invalidate();
                return;
            }
            _ => return,
        }
        self.search_start();
    }

    pub fn search_collapse_all(&mut self) {
        // every folder of the tree, also the ones hidden in collapsed folders
        let dirs: Vec<String> = if self.srch.tree { tree_rows(&self.srch.files, &HashSet::new(), &HashSet::new()).2.into_iter().map(|d| d.path).collect() } else { Vec::new() };
        let all_collapsed = self.srch.files.iter().all(|f| self.srch.collapsed.contains(&f.path)) && dirs.iter().all(|d| self.srch.collapsed_dirs.contains(d));
        if all_collapsed {
            self.srch.collapsed.clear();
            self.srch.collapsed_dirs.clear();
        } else {
            self.srch.collapsed = self.srch.files.iter().map(|f| f.path.clone()).collect();
            self.srch.collapsed_dirs.extend(dirs);
        }
        self.srch.sel = None;
        self.srch.rebuild_rows();
        self.clamp_scroll(Area::Search);
        self.invalidate();
    }

    /// View as Tree / View as List: the results as a folder tree or a list of files. The
    /// selected file or match stays selected.
    pub fn search_toggle_tree(&mut self) {
        let cur = self.srch.sel.and_then(|i| self.srch.rows.get(i).copied()).filter(|r| !matches!(r, SRow::Dir(_)));
        self.st.search_tree = !self.st.search_tree;
        self.st.save();
        self.srch.tree = self.st.search_tree;
        self.srch.rebuild_rows();
        self.srch.sel = cur.and_then(|r| self.srch.rows.iter().position(|x| *x == r));
        self.clamp_scroll(Area::Search);
        if let Some(i) = self.srch.sel {
            self.reveal_row(Area::Search, i);
        }
        self.invalidate();
    }

    pub fn search_click(&mut self, what: u8) {
        match what {
            S_TOGGLE => {
                self.srch.show_replace = !self.srch.show_replace;
                self.layout();
                if self.srch.show_replace {
                    crate::textbox::set_query_text(self.srch.repl_edit, &self.srch.replace_text.clone());
                }
                let to_replace = self.srch.show_replace;
                self.search_focus_edit(usize::from(to_replace));
            }
            // like VS Code, hiding the boxes keeps their patterns in use
            S_DETAILS => {
                self.srch.show_details = !self.srch.show_details;
                self.layout();
                if self.srch.show_details {
                    win::set_text(self.srch.glob_edits[0], &self.srch.include.clone());
                    win::set_text(self.srch.glob_edits[1], &self.srch.exclude.clone());
                    self.search_focus_edit(2);
                }
            }
            S_CASE | S_WORD | S_REGEX | S_PRESERVE => self.search_toggle(what),
            S_REPLACE_ALL => self.search_replace(None),
            S_FIND_INPUT => self.search_focus_edit(0),
            S_REPLACE_INPUT => self.search_focus_edit(1),
            S_INCLUDE_INPUT => self.search_focus_edit(2),
            S_EXCLUDE_INPUT => self.search_focus_edit(3),
            S_REFRESH => self.search_start(),
            S_CLEAR => self.search_clear(),
            S_COLLAPSE => self.search_collapse_all(),
            S_TREE => self.search_toggle_tree(),
            _ => {}
        }
        self.invalidate();
    }

    pub fn search_tooltip(&self, what: u8) -> Option<String> {
        Some(
            match what {
                S_TOGGLE => "Toggle Replace",
                S_CASE => "Match Case (Alt+C)",
                S_WORD => "Match Whole Word (Alt+W)",
                S_REGEX => "Use Regular Expression (Alt+R)",
                S_PRESERVE => "Preserve Case (Alt+P)",
                S_REPLACE_ALL => "Replace All (Ctrl+Alt+Enter)",
                S_REFRESH => "Refresh",
                S_CLEAR => "Clear Search Results",
                S_COLLAPSE => "Collapse All / Expand All",
                S_DETAILS => "Toggle Search Details",
                S_TREE if self.srch.tree => "View as List",
                S_TREE => "View as Tree",
                _ => return None,
            }
            .into(),
        )
    }

    pub fn search_row_tooltip(&self, i: usize) -> Option<String> {
        let path = match *self.srch.rows.get(i)? {
            SRow::Dir(di) => &self.srch.dirs.get(di)?.path,
            SRow::File(fi) => &self.srch.files.get(fi)?.path,
            SRow::Match(..) => return None,
        };
        Some(self.folder()?.join(path).display().to_string().replace('/', "\\"))
    }

    pub fn search_act_tooltip(&self, i: usize, a: u8) -> Option<String> {
        let row = *self.srch.rows.get(i)?;
        Some(
            match (a, row) {
                (A_REPLACE, SRow::Dir(_)) => "Replace All in Folder",
                (A_REPLACE, SRow::File(_)) => "Replace All in File",
                (A_REPLACE, SRow::Match(..)) => "Replace",
                (_, SRow::Dir(_)) => "Dismiss Folder",
                (_, SRow::File(_)) => "Dismiss File",
                (_, SRow::Match(..)) => "Dismiss",
            }
            .into(),
        )
    }

    // -------------------------------------------------------------- results

    /// Moving through the results with the keyboard: a match row is shown in the preview tab
    /// with the match selected, like a click (the keyboard stays in the list).
    pub(crate) fn search_select(&mut self, i: usize) {
        self.srch.sel = Some(i);
        self.focus = Focus::Search;
        if let Some(SRow::Match(fi, mi)) = self.srch.rows.get(i).copied() {
            if let Some(f) = self.srch.files.get(fi) {
                let (path, range) = (f.path.clone(), f.matches[mi].range);
                self.search_open(path, range, false);
            }
        }
        self.reveal_row(Area::Search, i);
        self.invalidate();
    }

    /// Clicking a row: a file row folds / unfolds its matches, a match opens in the preview tab
    /// (`pin`: a kept tab with the keyboard in it) with the match selected.
    pub fn search_activate(&mut self, i: usize, pin: bool) {
        let Some(row) = self.srch.rows.get(i).copied() else { return };
        self.srch.sel = Some(i);
        self.focus = Focus::Search;
        match row {
            SRow::Dir(_) => self.search_fold(row, None),
            SRow::File(_) if !pin => self.search_fold(row, None),
            SRow::File(fi) => {
                if let Some(f) = self.srch.files.get(fi) {
                    let path = f.path.clone();
                    self.open_file_viewer(path, true);
                    self.focus = Focus::Main;
                }
            }
            SRow::Match(fi, mi) => {
                let Some(f) = self.srch.files.get(fi) else { return };
                let (path, range) = (f.path.clone(), f.matches[mi].range);
                self.search_open(path, range, pin);
            }
        }
        self.invalidate();
    }

    /// The folder or file of `row` and whether it is a folder; None for a match.
    fn search_fold_key(&self, row: SRow) -> Option<(String, bool)> {
        match row {
            SRow::Dir(di) => Some((self.srch.dirs.get(di)?.path.clone(), true)),
            SRow::File(fi) => Some((self.srch.files.get(fi)?.path.clone(), false)),
            SRow::Match(..) => None,
        }
    }

    /// The folder or file row `row` shows its contents.
    fn search_row_open(&self, row: SRow) -> bool {
        match self.search_fold_key(row) {
            Some((p, true)) => !self.srch.collapsed_dirs.contains(&p),
            Some((p, false)) => !self.srch.collapsed.contains(&p),
            None => false,
        }
    }

    /// Folds (`Some(false)`), unfolds (`Some(true)`) or toggles a folder row or the matches of
    /// a file row.
    fn search_fold(&mut self, row: SRow, open: Option<bool>) {
        let Some((path, dir)) = self.search_fold_key(row) else { return };
        let is_open = self.search_row_open(row);
        let want = open.unwrap_or(!is_open);
        if want == is_open {
            return;
        }
        let set = if dir { &mut self.srch.collapsed_dirs } else { &mut self.srch.collapsed };
        if want {
            set.remove(&path);
        } else {
            set.insert(path.clone());
        }
        self.srch.rebuild_rows();
        let dirs = &self.srch.dirs;
        self.srch.sel = self.srch.rows.iter().position(|r| match *r {
            SRow::Dir(d) => dir && dirs[d].path == path,
            r => !dir && r == row,
        });
        self.clamp_scroll(Area::Search);
    }

    /// The row of the folder or file row `i` is in.
    fn search_parent(&self, i: usize) -> Option<usize> {
        let d = *self.srch.depth.get(i)?;
        if d == 0 {
            return None;
        }
        self.srch.depth[..i].iter().rposition(|&x| x == d - 1)
    }

    fn search_open(&mut self, path: String, range: Range, pin: bool) {
        self.open_file_viewer(path.clone(), pin);
        match &self.view {
            MainView::File(f) if f.path == path => self.search_show_match(range),
            MainView::Loading(_) => self.srch.pending = self.tabs.get(self.tab_active).map(|t| (t.gen, range)),
            _ => {}
        }
        if self.explorer_active() {
            self.explorer_reveal(&path);
        }
        self.focus = if pin { Focus::Main } else { Focus::Search };
        if pin {
            unsafe {
                SetFocus(self.hwnd);
            }
        }
        self.sync_term_focus();
    }

    /// Selects a match in the active file view (clamped to its text, which may have changed).
    fn search_show_match(&mut self, r: Range) {
        let MainView::File(f) = &self.view else { return };
        if f.lines.is_empty() {
            return;
        }
        let clamp = |p: Pos| {
            let l = p.0.min(f.lines.len() - 1);
            (l, p.1.min(char_len(&f.lines[l])))
        };
        let r = (clamp(r.0), clamp(r.1));
        self.find_select(r);
    }

    /// A view finished loading into the tab with `gen`: the match opened in it.
    pub fn take_search_pending(&mut self, gen: u64) {
        if let Some((g, r)) = self.srch.pending {
            if g == gen {
                self.srch.pending = None;
                self.search_show_match(r);
            }
        }
    }

    /// Removes a match, or the matches of a file or a folder, from the results.
    fn search_dismiss(&mut self, i: usize) {
        let Some(row) = self.srch.rows.get(i).copied() else { return };
        match row {
            SRow::Dir(di) => {
                let dir = self.srch.dirs[di].path.clone();
                for f in self.srch.files.iter_mut().filter(|f| in_dir(&f.path, &dir)) {
                    f.matches.iter_mut().for_each(|m| m.dismissed = true);
                }
            }
            SRow::File(fi) => self.srch.files[fi].matches.iter_mut().for_each(|m| m.dismissed = true),
            SRow::Match(fi, mi) => self.srch.files[fi].matches[mi].dismissed = true,
        }
        self.srch.rebuild_rows();
        self.clamp_scroll(Area::Search);
        self.invalidate();
    }

    pub fn search_act(&mut self, i: usize, a: u8) {
        match a {
            A_REPLACE => {
                if let Some(row) = self.srch.rows.get(i).copied() {
                    self.search_replace(Some(row));
                }
            }
            _ => self.search_dismiss(i),
        }
    }

    // -------------------------------------------------------------- replace

    /// Replace All (`target` None, after asking), or the matches of the folder, file or match
    /// of one row.
    pub fn search_replace(&mut self, target: Option<SRow>) {
        if self.srch.running || self.srch.done.as_ref() != Some(&self.srch.query()) {
            self.info("The search is not finished yet. Try again when it is done.");
            return;
        }
        let dir = match target {
            Some(SRow::Dir(di)) => self.srch.dirs.get(di).map(|d| d.path.clone()),
            _ => None,
        };
        // per file, which of its matches (in order) to replace
        let mut todo: Vec<(String, Vec<bool>)> = Vec::new();
        for (fi, f) in self.srch.files.iter().enumerate() {
            let keep: Vec<bool> = match target {
                Some(SRow::Dir(_)) if !dir.as_deref().is_some_and(|d| in_dir(&f.path, d)) => continue,
                Some(SRow::File(t) | SRow::Match(t, _)) if t != fi => continue,
                Some(SRow::Match(_, mi)) => (0..f.matches.len()).map(|k| k == mi).collect(),
                _ => f.matches.iter().map(|m| !m.dismissed).collect(),
            };
            if keep.contains(&true) {
                todo.push((f.path.clone(), keep));
            }
        }
        let n: usize = todo.iter().map(|(_, k)| k.iter().filter(|&&x| x).count()).sum();
        if n == 0 {
            self.info("No results to replace.");
            return;
        }
        if target.is_some() {
            self.search_do_replace(todo);
            return;
        }
        let files = todo.len();
        let rep = &self.srch.replace_text;
        let msg = format!(
            "Replace {n} occurrence{} across {files} file{} with '{rep}'?",
            if n == 1 { "" } else { "s" },
            if files == 1 { "" } else { "s" }
        );
        self.confirm(&msg, "Files open in a tab are changed in the tab (and saved when they had no unsaved changes).", &["Replace"], move |a, _| a.search_do_replace(todo));
    }

    fn search_do_replace(&mut self, todo: Vec<(String, Vec<bool>)>) {
        let Some(root) = self.folder() else { return };
        let q = self.srch.query();
        let Ok(Some(mut search)) = find::Search::new(&q.text, q.case, q.word, q.regex) else { return };
        let rep = self.srch.replace_text.clone();
        let preserve = self.srch.preserve;
        let (mut count, mut files) = (0usize, 0usize);
        let mut errors = Vec::new();
        let mut stale = Vec::new();
        let mut reload_active = false;
        for (path, keep) in todo {
            let Some(fi) = self.srch.files.iter().position(|f| f.path == path) else { continue };
            let (old, complete) = {
                let f = &self.srch.files[fi];
                (f.matches.iter().map(|m| m.dismissed).collect::<Vec<bool>>(), f.complete)
            };
            if old.len() != keep.len() {
                stale.push(path);
                continue;
            }
            // The file may have changed since the search ran. Its matches are told apart by
            // their order, which is only safe while the file still has as many of them.
            let fresh = |search: &mut find::Search, lines: &[String]| {
                let now = search.all(lines, None, usize::MAX).0.len();
                if complete {
                    now == old.len()
                } else {
                    now >= old.len()
                }
            };
            let mut k = 0usize;
            let mut keep_fn = |_: Pos, _: Pos| {
                let r = keep.get(k).copied().unwrap_or(false);
                k += 1;
                r
            };
            let key = format!("file:{path}");
            // a tab without unsaved changes whose file changed on disk holds old text: the file
            // is replaced on disk, and the tab reloads it
            // (the tab may be in another editor group)
            let tab = self.find_tab(&key).filter(|&(g, i)| matches!(self.group_view(g, i), MainView::File(f) if f.ed.editable && (f.ed.dirty() || !crate::editor::changed_on_disk(&root, f))));
            let new_lines = if let Some((g, i)) = tab {
                let was_dirty = self.group_tab_dirty(g, i);
                let MainView::File(f) = self.group_view_mut(g, i) else { continue };
                if !fresh(&mut search, &f.lines) {
                    stale.push(path);
                    continue;
                }
                let Some((first, old_end, text, n)) = find::replace_lines(&mut search, &f.lines, &rep, preserve, &mut keep_fn) else { continue };
                let (cur, anchor) = (f.ed.cur, f.ed.anchor);
                f.edit_range((first, 0), old_end, &text);
                let clamp = |f: &FileView, p: Pos| {
                    let l = p.0.min(f.lines.len() - 1);
                    (l, p.1.min(char_len(&f.lines[l])))
                };
                let (c, a) = (clamp(f, cur), clamp(f, anchor));
                f.move_to(a, false);
                f.move_to(c, true);
                let lines = f.lines.clone();
                if let Some(t) = self.group_tab_mut(g, i) {
                    t.preview = false;
                }
                count += n;
                files += 1;
                if !was_dirty {
                    self.with_group(g, |a| a.save_tab(i, false));
                }
                lines
            } else {
                match replace_on_disk(&root, &path, &mut search, &rep, preserve, &mut keep_fn, &mut |s, l| fresh(s, l)) {
                    Ok(Some((n, lines))) => {
                        if n > 0 {
                            count += n;
                            files += 1;
                            reload_active |= self.find_tab(&key).is_some();
                        }
                        lines
                    }
                    Ok(None) => {
                        stale.push(path);
                        continue;
                    }
                    Err(e) => {
                        errors.push(e);
                        continue;
                    }
                }
            };
            // The results follow the file without searching again, so dismissed matches stay
            // dismissed: the matches left are the ones not replaced, in the same order (unless
            // the replacement text itself matches; then they all show again).
            let left: Vec<bool> = old.iter().zip(&keep).filter(|(_, &r)| !r).map(|(&d, _)| d).collect();
            let (mut matches, more) = file_matches(&mut search, &new_lines, MAX_RESULTS);
            if !complete {
                matches.truncate(left.len());
            }
            if matches.len() == left.len() {
                for (m, &d) in matches.iter_mut().zip(&left) {
                    m.dismissed = d;
                }
            }
            if let Some(f) = self.srch.files.get_mut(fi) {
                f.matches = matches;
                f.complete = complete && !more;
            }
        }
        if let Some(e) = errors.first() {
            let more = if errors.len() > 1 { format!(" (and {} more)", errors.len() - 1) } else { String::new() };
            self.error(format!("{e}{more}"));
        }
        if !stale.is_empty() {
            let names = stale.iter().take(3).map(|p| format!("'{p}'")).collect::<Vec<_>>().join(", ");
            let more = if stale.len() > 3 { format!(" and {} more", stale.len() - 3) } else { String::new() };
            let was = if stale.len() == 1 { "was" } else { "were" };
            self.error(format!("{names}{more} changed since the search and {was} not replaced. Refresh the search and try again."));
        }
        if count > 0 {
            self.info(format!("Replaced {count} occurrence{} across {files} file{}.", if count == 1 { "" } else { "s" }, if files == 1 { "" } else { "s" }));
        }
        if reload_active {
            self.each_group(|a| a.reload_text_view_if_changed());
        }
        self.refresh();
        self.srch.rebuild_rows();
        self.clamp_scroll(Area::Search);
        self.invalidate();
    }

    // -------------------------------------------------------------- keys

    /// Keys in the search, replace, include and exclude boxes (`which` 0 to 3); true when
    /// handled.
    pub fn search_edit_key(&mut self, vk: u16, ctrl: bool, shift: bool, alt: bool, which: usize) -> bool {
        match vk {
            // Enter: search now; Ctrl+Alt+Enter: replace all
            0x0D => {
                if ctrl && alt {
                    self.search_replace(None);
                } else if ctrl && !shift && which < 2 {
                    // Ctrl+Enter: a new line in the query, like VS Code's search input
                    crate::textbox::insert_newline(self.srch.edit(which));
                } else if !ctrl && !alt {
                    self.search_start();
                }
                true
            }
            0x1B => {
                // the keyboard goes to the results
                self.focus = Focus::Search;
                unsafe {
                    SetFocus(self.hwnd);
                }
                self.invalidate();
                true
            }
            // Tab: the shown boxes in order, then the results and the editor (Shift+Tab goes
            // back), see `focus_cycle`
            0x09 if !ctrl && !alt => {
                self.focus_cycle(shift);
                true
            }
            // Down: into the results
            0x28 if !ctrl && !alt && !shift && !self.srch.rows.is_empty() => {
                self.search_focus_results();
                true
            }
            0x52 if alt && shift && !ctrl => {
                self.exec(Cmd::RevealInExplorer);
                true
            }
            0x43 | 0x57 | 0x52 | 0x50 if alt && !ctrl => self.search_alt_key(vk),
            0x41 if ctrl && !shift && !alt => {
                let h = self.srch.edit(which);
                unsafe {
                    SendMessageW(h, 0x00B1, 0, -1);
                }
                true
            }
            // Ctrl+Shift+F / Ctrl+Shift+H in the view: its search / replace box
            0x46 if ctrl && shift && !alt => {
                self.search_focus_edit(0);
                true
            }
            0x48 if ctrl && shift && !alt => {
                self.srch.show_replace = true;
                self.layout();
                crate::textbox::set_query_text(self.srch.repl_edit, &self.srch.replace_text.clone());
                self.search_focus_edit(1);
                true
            }
            // the other shortcuts work as anywhere else; Ctrl+C / V / X / Z go to the box
            _ if (ctrl && !alt) || (0x70..=0x87).contains(&vk) => self.global_key(vk, ctrl, shift),
            _ => false,
        }
    }

    /// Alt+C / W / R / P while the Search view has the keyboard.
    pub fn search_alt_key(&mut self, vk: u16) -> bool {
        match vk {
            0x43 => self.search_toggle(S_CASE),
            0x57 => self.search_toggle(S_WORD),
            0x52 => self.search_toggle(S_REGEX),
            0x50 if self.srch.show_replace => self.search_toggle(S_PRESERVE),
            _ => return false,
        }
        self.invalidate();
        true
    }

    pub(crate) fn search_focus_results(&mut self) {
        self.focus = Focus::Search;
        if self.srch.sel.is_none() && !self.srch.rows.is_empty() {
            self.srch.sel = Some(0);
        }
        unsafe {
            SetFocus(self.hwnd);
        }
        if let Some(i) = self.srch.sel {
            self.reveal_row(Area::Search, i);
        }
        self.invalidate();
    }

    /// Keys of the results list.
    pub fn search_key(&mut self, vk: u16) {
        let n = self.srch.rows.len();
        if n == 0 || !self.search_visible() {
            if vk == 0x26 || vk == 0x0D {
                self.search_focus_edit(0);
            }
            return;
        }
        let cur = self.srch.sel;
        let c = cur.unwrap_or(0);
        let next = match vk {
            // Up on the first row goes back to the search box
            0x26 if c == 0 => {
                self.search_focus_edit(0);
                return;
            }
            0x26 => Some(c - 1),
            0x28 => Some(if cur.is_none() { 0 } else { (c + 1).min(n - 1) }),
            0x24 => Some(0),
            0x23 => Some(n - 1),
            0x21 => Some(c.saturating_sub(self.page_rows(Area::Search))),
            0x22 => Some((c + self.page_rows(Area::Search)).min(n - 1)),
            _ => None,
        };
        if let Some(i) = next {
            self.search_select(i);
            return;
        }
        match vk {
            // Enter opens a match in a kept tab, Space in the preview tab
            0x0D => self.search_activate(c, matches!(self.srch.rows[c], SRow::Match(..))),
            0x20 => self.search_activate(c, false),
            // Left folds an open folder or file, else goes to the row it is in; Right unfolds
            0x25 => {
                let row = self.srch.rows[c];
                if self.search_row_open(row) {
                    self.search_fold(row, Some(false));
                } else if let Some(p) = self.search_parent(c) {
                    self.srch.sel = Some(p);
                }
            }
            0x27 => self.search_fold(self.srch.rows[c], Some(true)),
            0x2E | 0x08 if cur.is_some() => self.search_dismiss(c),
            _ => {}
        }
        if let Some(i) = self.srch.sel {
            self.reveal_row(Area::Search, i);
        }
        self.invalidate();
    }

    // -------------------------------------------------------------- painting

    pub fn paint_search(&mut self, g: &Gfx) {
        let l = self.l;
        let t = &self.t;
        g.fill(&l.sidebar, t.sidebar);
        let edge = if self.st.sidebar_right { l.sidebar.left - 1 } else { l.sidebar.right };
        g.vline(edge, l.sidebar.top, l.sidebar.bottom, t.border);
        let geo = self.search_geo();
        let hover = self.hover;
        let mut hits: Vec<(RECT, Hit)> = Vec::new();
        let s2 = self.s(2);
        // title and its buttons
        let bs = self.s(22);
        let by = l.title.top + (rh(&l.title) - bs) / 2;
        let mut x = l.title.right - self.s(8) - bs;
        let has = !self.srch.files.is_empty();
        // right to left, as VS Code's: Refresh, Clear, View as Tree / List, Collapse All
        for (what, glyph, enabled) in [(S_COLLAPSE, '\u{E70E}', has), (S_TREE, ' ', true), (S_CLEAR, '\u{E894}', has || !self.srch.query.is_empty()), (S_REFRESH, '\u{E72C}', !self.srch.query.is_empty())] {
            let r = xywh(x, by, bs, bs);
            if enabled && hover == Hit::Search(what) {
                g.round_rect(&r, self.s(5), t.toolbar_hover, None);
            }
            if what == S_TREE {
                self.paint_tree_toggle(g, &r);
            } else {
                g.icon(&r, glyph, self.fonts.icon, if enabled { t.fg } else { t.fg_dim });
            }
            if enabled {
                hits.push((r, Hit::Search(what)));
            }
            x -= bs + self.s(2);
        }
        g.text_in(&rect(l.title.left + self.s(20), l.title.top, x + bs, l.title.bottom), "SEARCH", self.fonts.cap, t.fg, DT_LINE);
        // the replace toggle
        let r = geo.toggle;
        if hover == Hit::Search(S_TOGGLE) {
            g.round_rect(&r, s2 + 1, t.toolbar_hover, None);
        }
        g.icon(&r, if self.srch.show_replace { '\u{E70D}' } else { '\u{E76C}' }, self.fonts.icon_small, t.fg);
        hits.push((r, Hit::Search(S_TOGGLE)));
        // the input boxes, with their option toggles inside on the right
        let focus = unsafe { GetFocus() };
        let error = self.srch.error.is_some();
        let mut boxes = vec![(geo.find_in, 0, S_FIND_INPUT)];
        if self.srch.show_replace {
            boxes.push((geo.repl_in, 1, S_REPLACE_INPUT));
        }
        // the "..." toggle, then the include / exclude boxes with their labels
        let r = geo.details;
        if hover == Hit::Search(S_DETAILS) {
            g.round_rect(&r, s2 + 1, t.toolbar_hover, None);
        }
        g.icon(&r, '\u{E712}', self.fonts.icon_small, t.fg);
        hits.push((r, Hit::Search(S_DETAILS)));
        if self.srch.show_details {
            for (k, label) in ["files to include", "files to exclude"].into_iter().enumerate() {
                g.text_in(&geo.labels[k], label, self.fonts.small, t.fg_dim, DT_LINE);
                boxes.push((geo.globs[k], 2 + k, if k == 0 { S_INCLUDE_INPUT } else { S_EXCLUDE_INPUT }));
            }
        }
        for (r, which, what) in boxes {
            let edit = self.srch.edit(which);
            g.fill(&r, t.input_bg);
            let border = if which == 0 && error {
                t.error
            } else if focus == edit && !edit.is_null() {
                t.focus
            } else {
                t.input_border
            };
            g.frame(&r, border);
            hits.push((r, Hit::Search(what)));
            let opts: &[(u8, &str, bool)] = match which {
                0 => &[(S_CASE, "Aa", self.srch.case), (S_WORD, "ab", self.srch.word), (S_REGEX, ".*", self.srch.regex)],
                1 => &[(S_PRESERVE, "AB", self.srch.preserve)],
                _ => &[],
            };
            let oy = r.top + (rh(&r) - self.s(20)) / 2;
            let mut ox = r.right - self.s(3) - geo.opt_w * opts.len() as i32;
            for &(w, label, on) in opts {
                let or = xywh(ox, oy, geo.opt_w - self.s(2), self.s(20));
                let hit = Hit::Search(w);
                if on {
                    g.round_rect(&or, s2 + 1, blend_colorref(t.input_bg, t.accent, 0.3), Some(t.accent));
                } else if hover == hit {
                    g.round_rect(&or, s2 + 1, t.toolbar_hover, None);
                }
                g.text_in(&or, label, self.fonts.small, if on { t.fg_strong } else { t.fg }, DT_LINE | windows_sys::Win32::Graphics::Gdi::DT_CENTER);
                if w == S_WORD {
                    let (x0, x1, y) = (or.left + self.s(5), or.right - self.s(5), or.bottom - self.s(5));
                    g.hline(x0, x1, y, t.fg);
                    g.vline(x0, y - self.s(2), y + 1, t.fg);
                    g.vline(x1 - 1, y - self.s(2), y + 1, t.fg);
                }
                hits.push((or, hit));
                ox += geo.opt_w;
            }
        }
        if self.srch.show_replace {
            let r = geo.repl_all;
            let enabled = has && !self.srch.running;
            if enabled && hover == Hit::Search(S_REPLACE_ALL) {
                g.round_rect(&r, s2 + 1, t.toolbar_hover, None);
            }
            g.icon(&r, '\u{E8EE}', self.fonts.icon_small, if enabled { t.fg } else { t.fg_dim });
            if enabled {
                hits.push((r, Hit::Search(S_REPLACE_ALL)));
            }
        }
        // what was found
        let n = self.srch.match_count();
        let (msg, color) = if let Some(e) = &self.srch.error {
            (e.clone(), t.error)
        } else if self.folder().is_none() {
            ("Open a folder to search in its files.".to_string(), t.fg_dim)
        } else if self.srch.running && self.srch.files.is_empty() {
            ("Searching...".to_string(), t.fg_dim)
        } else if self.srch.done.is_none() {
            (String::new(), t.fg_dim)
        } else if n == 0 {
            ("No results found.".to_string(), t.fg_dim)
        } else {
            let files = self.srch.files.len();
            let mut m = format!("{n} result{} in {files} file{}", if n == 1 { "" } else { "s" }, if files == 1 { "" } else { "s" });
            if self.srch.capped {
                m.push_str(" (only the first ones are shown)");
            }
            if self.srch.running {
                m.push_str(" - searching...");
            }
            (m, t.fg_dim)
        };
        g.text_in(&geo.msg, &msg, self.fonts.small, color, DT_LINE);
        self.hits.extend(hits);
        self.paint_search_results(g, geo.list);
    }

    /// The View as Tree / View as List button's icon, drawn like VS Code's: in list view a tree
    /// (a line, then two indented lines hanging from it) to switch to, in tree view a flat list.
    fn paint_tree_toggle(&self, g: &Gfx, r: &RECT) {
        let c = self.t.fg;
        let (w, step) = (self.s(14), self.s(4));
        let x0 = r.left + (rw(r) - w) / 2;
        let x1 = x0 + w;
        let y0 = r.top + (rh(r) - 2 * step) / 2;
        let thick = |x0: i32, x1: i32, y: i32| {
            g.hline(x0, x1, y, c);
            g.hline(x0, x1, y + 1, c);
        };
        if self.srch.tree {
            for k in 0..3 {
                thick(x0, x1, y0 + k * step);
            }
        } else {
            let ix = x0 + self.s(5);
            thick(x0, x1, y0);
            g.vline(x0 + self.s(1), y0, y0 + 2 * step + 2, c);
            for k in 1..3 {
                let y = y0 + k * step;
                g.hline(x0 + self.s(1), ix - self.s(1), y, c);
                thick(ix, x1, y);
            }
        }
    }

    fn paint_search_results(&mut self, g: &Gfx, r: RECT) {
        let rh22 = self.s(22);
        let saved = g.clip(&r);
        let scroll = self.scroll[Area::Search as usize];
        let first = (scroll / rh22).max(0) as usize;
        let n = (rh(&r) / rh22 + 2) as usize;
        let area_focused = self.main_has_focus() && self.focus == Focus::Search;
        let sel = self.srch.sel;
        let replace = self.srch.show_replace;
        let rep_label: String = self.srch.replace_text.chars().map(|c| if c == '\t' { ' ' } else { c }).collect();
        let m = self.hits.len();
        let rows: Vec<(usize, SRow)> = self.srch.rows.iter().copied().enumerate().skip(first).take(n).collect();
        for (i, row) in rows {
            let y = r.top + i as i32 * rh22 - scroll;
            let rr = rect(r.left, y, r.right, y + rh22);
            let row_hit = Hit::SearchRow(i);
            let hovered = self.hover == row_hit || matches!(self.hover, Hit::SearchAct(k, _) if k == i);
            let t = &self.t;
            if sel == Some(i) {
                g.fill(&rr, if area_focused { t.sel } else { t.sel_inactive });
                if area_focused {
                    g.frame(&rr, t.focus);
                }
            } else if hovered {
                g.fill(&rr, t.hover);
            }
            self.hits.push((rr, row_hit));
            // hover actions on the right
            let acts: Vec<(u8, char)> = if hovered || sel == Some(i) {
                let mut v = Vec::new();
                if replace {
                    v.push((A_REPLACE, if matches!(row, SRow::Match(..)) { '\u{E8AB}' } else { '\u{E8EE}' }));
                }
                v.push((A_DISMISS, '\u{E711}'));
                v
            } else {
                Vec::new()
            };
            let bw = self.s(22);
            let mut ax = rr.right - self.s(8) - bw;
            let mut acts_left = rr.right - self.s(8);
            for (a, glyph) in acts.iter().rev() {
                let ar = xywh(ax, y, bw, rh22);
                let hit = Hit::SearchAct(i, *a);
                if self.hover == hit {
                    g.round_rect(&rect(ar.left, ar.top + self.s(1), ar.right, ar.bottom - self.s(1)), self.s(4), self.t.toolbar_hover, None);
                }
                g.icon(&ar, *glyph, self.fonts.icon_small, self.t.fg);
                self.hits.push((ar, hit));
                acts_left = ax;
                ax -= bw;
            }
            // tree rows are indented by their level; a match lines up under its file's name
            let level = self.srch.depth.get(i).copied().unwrap_or(0) as i32 - matches!(row, SRow::Match(..)) as i32;
            let indent = level.max(0) * self.s(crate::ui::TREE_INDENT);
            let t = &self.t;
            match row {
                SRow::Dir(_) | SRow::File(_) => {
                    let (name, dir, count, glyph) = match row {
                        SRow::Dir(di) => {
                            let d = &self.srch.dirs[di];
                            (d.label.as_str(), "", d.count, '\u{E8B7}')
                        }
                        SRow::File(fi) => {
                            let f = &self.srch.files[fi];
                            // the folder is shown by the tree itself; list view shows it after the name
                            let (dir, name) = match f.path.rsplit_once('/') {
                                Some((d, n)) => (if self.srch.tree { "" } else { d }, n),
                                None => ("", f.path.as_str()),
                            };
                            (name, dir, f.shown(), '\u{E8A5}')
                        }
                        SRow::Match(..) => unreachable!(),
                    };
                    let open = self.search_row_open(row);
                    let x0 = rr.left + self.s(8) + indent;
                    g.icon(&xywh(x0, y, self.s(16), rh22), if open { '\u{E70D}' } else { '\u{E76C}' }, self.fonts.icon_small, t.fg);
                    g.icon(&xywh(x0 + self.s(18), y, self.s(16), rh22), glyph, self.fonts.icon_small, t.fg_dim);
                    // the match count badge, then the name and the folder (dimmed)
                    let count = count.to_string();
                    let cw = g.text_w(&count, self.fonts.cap).max(self.s(8)) + self.s(10);
                    let badge_right = if acts.is_empty() { rr.right - self.s(10) } else { acts_left - self.s(4) };
                    let b = rect(badge_right - cw, y + self.s(3), badge_right, y + rh22 - self.s(3));
                    g.round_rect(&b, self.s(16), t.badge_bg, None);
                    g.text_in(&b, &count, self.fonts.cap, t.badge_fg, DT_LINE | windows_sys::Win32::Graphics::Gdi::DT_CENTER);
                    let tx = x0 + self.s(38);
                    let right = b.left - self.s(6);
                    let nw = g.text_w(name, self.fonts.ui);
                    g.text_in(&rect(tx, y, right, y + rh22), name, self.fonts.ui, t.fg, DT_LINE);
                    if !dir.is_empty() && tx + nw + self.s(8) < right {
                        g.text_in(&rect(tx + nw + self.s(6), y, right, y + rh22), dir, self.fonts.small, t.fg_dim, DT_LINE);
                    }
                }
                SRow::Match(fi, mi) => {
                    let mt = &self.srch.files[fi].matches[mi];
                    let x0 = rr.left + self.s(46) + indent;
                    let clip = rect(x0, y, if acts.is_empty() { rr.right - self.s(8) } else { acts_left - self.s(2) }, y + rh22);
                    let chars: Vec<char> = mt.preview.chars().collect();
                    let (hs, he) = (mt.hl.0.min(chars.len()), mt.hl.1.min(chars.len()));
                    let before: String = chars[..hs].iter().collect();
                    let mid: String = chars[hs..he].iter().collect();
                    let after: String = chars[he..].iter().collect();
                    let font = self.fonts.ui;
                    let th = g.text_height(&rr, "Ag", font, DT_LINE);
                    let ty = y + (rh22 - th) / 2;
                    let w16 = |s: &str| s.encode_utf16().collect::<Vec<u16>>();
                    let mut x = x0;
                    g.text_clip(x, ty, &w16(&before), font, t.fg, &clip);
                    x += g.text_w(&before, font);
                    let mw = g.text_w(&mid, font);
                    let hl = rect(x, y + self.s(3), (x + mw).min(clip.right), y + rh22 - self.s(3));
                    if replace {
                        // the match struck through, then its replacement, like VS Code
                        if hl.right > hl.left {
                            g.fill(&hl, t.del_text);
                        }
                        g.text_clip(x, ty, &w16(&mid), font, t.fg, &clip);
                        if x < clip.right {
                            g.hline(x, (x + mw).min(clip.right), y + rh22 / 2, t.fg);
                        }
                        x += mw;
                        let rw_ = g.text_w(&rep_label, font);
                        let ins = rect(x, y + self.s(3), (x + rw_).min(clip.right), y + rh22 - self.s(3));
                        if ins.right > ins.left {
                            g.fill(&ins, t.ins_text);
                        }
                        g.text_clip(x, ty, &w16(&rep_label), font, t.fg, &clip);
                        x += rw_;
                    } else {
                        if hl.right > hl.left {
                            g.fill(&hl, t.find_match);
                        }
                        g.text_clip(x, ty, &w16(&mid), font, t.fg, &clip);
                        x += mw;
                    }
                    g.text_clip(x, ty, &w16(&after), font, t.fg, &clip);
                }
            }
        }
        self.clip_hits(m, r);
        g.unclip(saved);
        self.draw_scrollbar(g, Area::Search);
    }

    /// Context menu of result row `i`.
    pub fn search_menu(&mut self, i: usize, m: &mut crate::ui::Menu) -> Vec<win::MenuItem> {
        let mut v = Vec::new();
        let Some(row) = self.srch.rows.get(i).copied() else { return v };
        self.srch.sel = Some(i);
        self.focus = Focus::Search;
        let replace = self.srch.show_replace;
        match row {
            SRow::Dir(di) => {
                let Some(d) = self.srch.dirs.get(di) else { return v };
                let rel = d.path.clone();
                v.push(m.it_if("Replace All in Folder", replace, move |a| a.search_act(i, A_REPLACE)));
                v.push(m.it("Dismiss", move |a| a.search_dismiss(i)));
                v.push(win::MenuItem::Sep);
                let abs = self.folder().map(|r| r.join(&rel).display().to_string().replace('/', "\\")).unwrap_or_default();
                v.push(m.it("Copy Path", move |a| win::set_clipboard(a.hwnd, &abs)));
                v.push(m.it("Copy Relative Path", move |a| win::set_clipboard(a.hwnd, &rel)));
            }
            SRow::File(fi) => {
                let Some(f) = self.srch.files.get(fi) else { return v };
                let path = f.path.clone();
                let (p1, p2) = (path.clone(), path.clone());
                v.push(m.it("Open File", move |a| {
                    a.open_file_viewer(p1, true);
                    a.focus = Focus::Main;
                }));
                v.push(win::MenuItem::Sep);
                v.push(m.it_if("Replace All in File", replace, move |a| a.search_act(i, A_REPLACE)));
                v.push(m.it("Dismiss", move |a| a.search_dismiss(i)));
                v.push(win::MenuItem::Sep);
                let abs = self.folder().map(|r| r.join(&path).display().to_string().replace('/', "\\")).unwrap_or_default();
                v.push(m.it("Copy Path", move |a| win::set_clipboard(a.hwnd, &abs)));
                v.push(m.it("Copy Relative Path", move |a| win::set_clipboard(a.hwnd, &p2)));
            }
            SRow::Match(fi, mi) => {
                let text = self.srch.files.get(fi).and_then(|f| f.matches.get(mi)).map(|m| m.preview.trim_start_matches('\u{2026}').to_string()).unwrap_or_default();
                v.push(m.it("Open", move |a| a.search_activate(i, true)));
                v.push(win::MenuItem::Sep);
                v.push(m.it_if("Replace", replace, move |a| a.search_act(i, A_REPLACE)));
                v.push(m.it("Dismiss", move |a| a.search_dismiss(i)));
                v.push(win::MenuItem::Sep);
                v.push(m.it("Copy", move |a| win::set_clipboard(a.hwnd, &text)));
            }
        }
        v.push(win::MenuItem::Sep);
        v.push(m.it("Collapse All / Expand All", |a| a.search_collapse_all()));
        v.push(m.it("Clear Search Results", |a| a.search_clear()));
        v.push(m.check_cmd("View as Tree", self.srch.tree, Cmd::SearchToggleTree));
        v
    }
}

/// Replaces the kept matches of file `rel` on disk: the number replaced and the file's new
/// lines, or None (nothing written) when `fresh` says the file no longer fits the results.
#[allow(clippy::type_complexity)]
fn replace_on_disk(
    root: &Path,
    rel: &str,
    search: &mut find::Search,
    rep: &str,
    preserve: bool,
    keep: &mut dyn FnMut(Pos, Pos) -> bool,
    fresh: &mut dyn FnMut(&mut find::Search, &[String]) -> bool,
) -> Result<Option<(usize, Vec<String>)>, String> {
    let p = root.join(rel);
    let bytes = std::fs::read(&p).map_err(|e| format!("Failed to read '{rel}': {e}"))?;
    let Some((text, enc, lossless)) = editor::decode(&bytes) else { return Ok(None) };
    if !lossless {
        return Err(format!("'{rel}' was not changed: it has invalid UTF-8 / UTF-16 that saving would change."));
    }
    let (lines, crlf) = crate::explorer::split_lines(&text);
    if !fresh(search, &lines) {
        return Ok(None);
    }
    let Some((first, old_end, new, n)) = find::replace_lines(search, &lines, rep, preserve, keep) else { return Ok(Some((0, lines))) };
    let out = with_line_ends(&text, &lines, first, old_end.0, &new, crlf);
    std::fs::write(&p, editor::encode_text(&out, enc)).map_err(|e| format!("Failed to save '{rel}': {e}"))?;
    Ok(Some((n, crate::explorer::split_lines(&out).0)))
}

/// The text of a file whose lines `first..=last` (of `lines`, from `split_lines(text)`) become
/// `new` ('\n' separated). Every line keeps its own line ending, so a file with mixed endings
/// only changes where text was replaced: lines the replacement keeps one to one keep theirs,
/// and line breaks it adds or removes take the file's usual ending.
fn with_line_ends(text: &str, lines: &[String], first: usize, last: usize, new: &str, crlf: bool) -> String {
    // the same line breaks split_lines found ("\r\n", "\n" or a lone "\r")
    let ends: Vec<&str> = crate::explorer::lines_with_ends(text).map(|(_, e)| e).collect();
    let nl = if crlf { "\r\n" } else { "\n" };
    let parts: Vec<&str> = new.split('\n').collect();
    let same = parts.len() == last - first + 1;
    let mut out = String::with_capacity(text.len() + new.len());
    for i in 0..first {
        out.push_str(&lines[i]);
        out.push_str(ends[i]);
    }
    for (k, part) in parts.iter().enumerate() {
        out.push_str(part);
        out.push_str(if k + 1 == parts.len() { ends[last] } else if same { ends[first + k] } else { nl });
    }
    for i in last + 1..lines.len() {
        out.push_str(&lines[i]);
        out.push_str(ends[i]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn q(text: &str, case: bool, word: bool, regex: bool) -> SQuery {
        SQuery { text: text.into(), case, word, regex, ..Default::default() }
    }

    #[test]
    fn replace_on_disk_keeps_each_line_ending() {
        let root = std::env::temp_dir().join(format!("devdeck-test-eol-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let run = |text: &str, q: &str, rep: &str, regex: bool| {
            std::fs::write(root.join("m.txt"), text).unwrap();
            let mut s = find::Search::new(q, true, false, regex).unwrap().unwrap();
            replace_on_disk(&root, "m.txt", &mut s, rep, false, &mut |_, _| true, &mut |_, _| true).unwrap();
            String::from_utf8(std::fs::read(root.join("m.txt")).unwrap()).unwrap()
        };
        // matches on lines far apart: the lines between keep their endings
        assert_eq!(run("foo\nx\r\ny\nfoo\r\nz", "foo", "bar", false), "bar\nx\r\ny\nbar\r\nz");
        assert_eq!(run("a\r\nfoo\nb\r\nc\r\n", "foo", "bar", false), "a\r\nbar\nb\r\nc\r\n");
        // a replacement that adds a line break uses the file's usual ending
        assert_eq!(run("a\r\nfoo\r\nb\n", "foo", "x\\ny", true), "a\r\nx\r\ny\r\nb\n");
        // a match across lines: the line ending after it stays
        assert_eq!(run("a\r\nb\nc\r\n", "a\\nb", "ab", true), "ab\nc\r\n");
        // lone CRs (old Mac files) are line breaks, and stay where nothing was replaced
        assert_eq!(run("a\rfoo\rb\r", "foo", "bar", false), "a\rbar\rb\r");
        assert_eq!(run("foo\rb", "^b", "c", true), "foo\rc");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn preview_cuts_around_the_match() {
        let (p, hl) = preview("    let x = foo;", 12, 15);
        assert_eq!(p, "let x = foo;");
        assert_eq!(&p.chars().collect::<Vec<_>>()[hl.0..hl.1].iter().collect::<String>(), "foo");
        let long = format!("{}needle tail", "a".repeat(100));
        let (p, hl) = preview(&long, 100, 106);
        assert!(p.starts_with('\u{2026}'));
        assert_eq!(&p.chars().collect::<Vec<_>>()[hl.0..hl.1].iter().collect::<String>(), "needle");
    }

    fn sfile(path: &str, n: usize) -> SFile {
        SFile { path: path.into(), matches: (0..n).map(|k| SMatch { range: ((k, 0), (k, 1)), preview: String::new(), hl: (0, 1), dismissed: false }).collect(), complete: true }
    }

    /// Tree rows as "depth:label" (folders end with '/', matches are "m"), and folder counts.
    fn tree(files: &[SFile], collapsed: &[&str], collapsed_dirs: &[&str]) -> (Vec<String>, Vec<usize>) {
        let c: HashSet<String> = collapsed.iter().map(|s| s.to_string()).collect();
        let cd: HashSet<String> = collapsed_dirs.iter().map(|s| s.to_string()).collect();
        let (rows, depth, dirs) = tree_rows(files, &c, &cd);
        assert_eq!(rows.len(), depth.len());
        let got = rows
            .iter()
            .zip(&depth)
            .map(|(r, d)| match r {
                SRow::Dir(i) => format!("{d}:{}/", dirs[*i].label),
                SRow::File(i) => format!("{d}:{}", files[*i].path.rsplit('/').next().unwrap()),
                SRow::Match(..) => format!("{d}:m"),
            })
            .collect();
        (got, dirs.iter().map(|d| d.count).collect())
    }

    #[test]
    fn tree_view_rows() {
        let files = vec![sfile("src/ui.rs", 1), sfile("README.md", 2), sfile("src/deep/x/y.rs", 1), sfile("docs/a/b.md", 3)];
        // folders first (compacted), then files, each file followed by its matches
        let (got, counts) = tree(&files, &[], &[]);
        assert_eq!(got, vec!["0:docs/a/", "1:b.md", "2:m", "2:m", "2:m", "0:src/", "1:deep/x/", "2:y.rs", "3:m", "1:ui.rs", "2:m", "0:README.md", "1:m", "1:m"]);
        assert_eq!(counts, vec![3, 2, 1]);
        // a collapsed folder hides what is in it, a collapsed file its matches
        let (got, _) = tree(&files, &["README.md"], &["src/deep/x", "docs/a"]);
        assert_eq!(got, vec!["0:docs/a/", "0:src/", "1:deep/x/", "1:ui.rs", "2:m", "0:README.md"]);
        assert!(in_dir("src/deep/x/y.rs", "src/deep") && !in_dir("srcx/a.rs", "src") && !in_dir("src", "src"));
    }

    #[test]
    fn searches_files_and_replaces_on_disk() {
        let root = std::env::temp_dir().join(format!("devdeck-test-search-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("a.txt"), "Foo foo\r\nbar FOO\r\n").unwrap();
        std::fs::write(root.join("src/b.rs"), "fn foo() {}\nfoobar\n").unwrap();
        std::fs::write(root.join("bin.dat"), b"foo\0\x01\x02").unwrap();
        let current = AtomicU64::new(1);
        let none = HashMap::new();
        // case-insensitive: every "foo", binary files skipped
        let (files, capped) = run(&root, false, &q("foo", false, false, false), &none, 1, &current);
        assert!(!capped);
        let mut got: Vec<(String, usize)> = files.iter().map(|f| (f.path.clone(), f.matches.len())).collect();
        got.sort();
        assert_eq!(got, vec![("a.txt".to_string(), 3), ("src/b.rs".to_string(), 2)]);
        // whole word and match case
        let (files, _) = run(&root, false, &q("foo", true, true, false), &none, 1, &current);
        let n: usize = files.iter().map(|f| f.matches.len()).sum();
        assert_eq!(n, 2);
        // unsaved text of a tab is searched instead of the file
        let buffers: HashMap<String, Vec<String>> = [("a.txt".to_string(), vec!["nothing here".to_string()])].into();
        let (files, _) = run(&root, false, &q("foo", false, false, false), &buffers, 1, &current);
        assert!(files.iter().all(|f| f.path != "a.txt"));
        // replace only the kept matches, keeping CRLF line endings
        let (files, _) = run(&root, false, &q("foo", false, false, false), &none, 1, &current);
        let a = files.iter().find(|f| f.path == "a.txt").unwrap();
        let keep: HashSet<Range> = [a.matches[0].range, a.matches[2].range].into();
        let mut search = find::Search::new("foo", false, false, false).unwrap().unwrap();
        let n = replace_on_disk(&root, "a.txt", &mut search, "baz", true, &mut |s, e| keep.contains(&(s, e)), &mut |_, _| true).unwrap().unwrap().0;
        assert_eq!(n, 2);
        assert_eq!(std::fs::read_to_string(root.join("a.txt")).unwrap(), "Baz foo\r\nbar BAZ\r\n");
        // regular expression with a group
        let mut search = find::Search::new(r"fn (\w+)", true, false, true).unwrap().unwrap();
        let n = replace_on_disk(&root, "src/b.rs", &mut search, "pub fn $1", false, &mut |_, _| true, &mut |_, _| true).unwrap().unwrap().0;
        assert_eq!(n, 1);
        assert_eq!(std::fs::read_to_string(root.join("src/b.rs")).unwrap(), "pub fn foo() {}\nfoobar\n");
        // an older search stops when a newer one starts
        let (files, _) = run(&root, false, &q("foo", false, false, false), &none, 1, &AtomicU64::new(2));
        assert!(files.is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn capped_only_when_a_match_is_left_out() {
        let root = std::env::temp_dir().join(format!("devdeck-test-search-cap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("a.txt"), "x\n".repeat(MAX_RESULTS)).unwrap();
        for k in 0..20 {
            std::fs::write(root.join(format!("b{k}.txt")), "nothing\n").unwrap();
        }
        let current = AtomicU64::new(1);
        let none = HashMap::new();
        // exactly MAX_RESULTS matches, with files left to search: nothing was left out
        let (files, capped) = run(&root, false, &q("x", true, false, false), &none, 1, &current);
        assert_eq!(files.iter().map(|f| f.matches.len()).sum::<usize>(), MAX_RESULTS);
        assert!(!capped);
        // one more match in another file
        std::fs::write(root.join("b7.txt"), "x\n").unwrap();
        let (files, capped) = run(&root, false, &q("x", true, false, false), &none, 1, &current);
        assert_eq!(files.iter().map(|f| f.matches.len()).sum::<usize>(), MAX_RESULTS);
        assert!(capped);
        let _ = std::fs::remove_dir_all(&root);
    }

    fn sm(preview: &str, dismissed: bool) -> SMatch {
        SMatch { range: ((0, 0), (0, 1)), preview: preview.into(), hl: (0, 1), dismissed }
    }

    fn flags(v: &[SMatch]) -> Vec<bool> {
        v.iter().map(|m| m.dismissed).collect()
    }

    #[test]
    fn dismissed_matches_stay_dismissed() {
        let old = [sm("a", false), sm("b", true), sm("c", false)];
        // a match added before the dismissed one
        let mut new = [sm("x", false), sm("a", false), sm("b", false), sm("c", false)];
        carry_dismissed(&old, &mut new);
        assert_eq!(flags(&new), [false, false, true, false]);
        // one removed before it
        let mut new = [sm("b", false), sm("c", false)];
        carry_dismissed(&old, &mut new);
        assert_eq!(flags(&new), [true, false]);
        // as many matches as before, the dismissed one's line edited: by its place
        let mut new = [sm("a", false), sm("b!", false), sm("c", false)];
        carry_dismissed(&old, &mut new);
        assert_eq!(flags(&new), [false, true, false]);
    }

    #[test]
    fn include_exclude_and_changed_files() {
        let root = std::env::temp_dir().join(format!("devdeck-test-search-glob-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("src/deep")).unwrap();
        std::fs::create_dir_all(root.join("docs")).unwrap();
        for f in ["src/a.rs", "src/deep/b.md", "docs/c.md", "d.txt"] {
            std::fs::write(root.join(f), "foo\n").unwrap();
        }
        let current = AtomicU64::new(1);
        let none = HashMap::new();
        let mut query = q("foo", false, false, false);
        query.include = "src, *.md".into();
        query.exclude = "deep".into();
        let (files, _) = run(&root, false, &query, &none, 1, &current);
        let mut got: Vec<&str> = files.iter().map(|f| f.path.as_str()).collect();
        got.sort();
        assert_eq!(got, ["docs/c.md", "src/a.rs"]);
        // changed files: the reported paths (a folder stands for the files in it) are searched
        // again, a tab's unsaved text instead of its file, and a file that is gone (or in a
        // folder that is) loses its matches; excluded files stay out
        std::fs::create_dir_all(root.join("src/sub")).unwrap();
        std::fs::write(root.join("src/sub/e.rs"), "foo foo foo\n").unwrap();
        let results = vec!["docs/c.md".to_string(), "src/a.rs".to_string(), "src/old/x.rs".to_string()];
        let names = vec!["src/sub".to_string(), "src/old".to_string(), "src/deep/b.md".to_string()];
        let tabs = vec![("src/a.rs".to_string(), Some(vec!["foo foo".to_string()]))];
        let none = HashSet::new();
        let mut up = update(&root, false, &query, Some(names), tabs.clone(), &none, &results, None);
        up.sort_by(|a, b| a.0.cmp(&b.0));
        let got: Vec<(&str, usize)> = up.iter().map(|(p, m, _)| (p.as_str(), m.len())).collect();
        assert_eq!(got, [("src/a.rs", 2), ("src/old/x.rs", 0), ("src/sub/e.rs", 3)]);
        // a file with unsaved changes is not read from disk
        let dirty: HashSet<String> = ["src/sub/e.rs".to_string()].into();
        let up = update(&root, false, &query, Some(vec!["src/sub/e.rs".to_string()]), Vec::new(), &dirty, &results, None);
        assert!(up.is_empty());
        // too many changes to list: the files modified since `stamp`
        let later = SystemTime::now() + std::time::Duration::from_secs(3600);
        let up = update(&root, false, &query, None, Vec::new(), &none, &results, Some(later));
        assert_eq!(up.iter().map(|(p, ..)| p.as_str()).collect::<Vec<_>>(), ["src/old/x.rs"]);
        let up = update(&root, false, &query, None, Vec::new(), &none, &results, None);
        assert_eq!(up.iter().filter(|(_, m, _)| !m.is_empty()).count(), 3);
        let _ = std::fs::remove_dir_all(&root);
    }
}
