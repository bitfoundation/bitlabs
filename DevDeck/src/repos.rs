//! Repositories of the open folder, like VS Code's Git extension: the folder may be inside a
//! repository (a parent folder has it) and may hold repositories in its subfolders. The folder
//! stays open (Explorer, Search, editor tabs and terminals work on it) while Source Control
//! works on one of its repositories, the active one, which can be switched.
//!
//! Paths of the repository (status, diffs, `change:` tabs) are relative to its root; paths of
//! the folder (Explorer, Search, `file:` tabs, file views) are relative to the folder. A
//! `PathMap` converts between the two.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows_sys::Win32::UI::WindowsAndMessaging::{KillTimer, SetTimer};

use crate::app::{pi, post, App, JobResult, MainView, PickItem};
use crate::git;

/// How many folder levels under the open folder are searched (VS Code's
/// `git.repositoryScanMaxDepth`, which is 1 by default; projects of a mono repository are often
/// one level deeper).
pub const SCAN_DEPTH: usize = 3;

/// Folders that aren't searched: VS Code's `git.repositoryScanIgnoredFolders` (node_modules),
/// plus build output folders, which hold no repositories and can be big.
const SKIP: &[&str] = &[".git", "node_modules", "target", "bin", "obj"];

/// Stops a search of a folder with very many repositories.
const MAX_REPOS: usize = 200;

/// Rows of repositories the Repositories section shows (a last row opens the others in Switch
/// Repository).
pub const SECTION_ROWS: usize = 6;

/// `git status` processes run at a time for the overview of the repositories.
const STAT_WORKERS: usize = 4;

/// The least time between the end of a read of the repositories' states and the start of one
/// that file changes or a window activation ask for: a build or `npm install` in the folder
/// changes files all the time, and each read runs a `git status` in every repository.
const STAT_QUIET: Duration = Duration::from_secs(5);

/// Starts a read of the repositories' states that had to wait for `STAT_QUIET`.
pub const TIMER_REPOS: usize = 42;

/// What the overview of the repositories (the Repositories section, Switch Repository) shows of
/// a repository: its branch, how many changes it has and how far it is from its upstream.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RepoStat {
    /// The branch, or the short commit id of a detached HEAD.
    pub branch: String,
    /// Changes in all groups (staged, changes, merge), like VS Code's count badge.
    pub changes: usize,
    pub ahead: u32,
    pub behind: u32,
    pub upstream: bool,
    /// `git status` failed (e.g. the repository was deleted).
    pub error: bool,
}

impl RepoStat {
    pub fn from_status(s: &git::Status) -> RepoStat {
        let branch = match (&s.branch, &s.head) {
            (Some(b), _) => b.clone(),
            (None, Some(h)) => h.chars().take(8).collect(),
            (None, None) => String::new(),
        };
        RepoStat { branch, changes: s.files.len(), ahead: s.ahead, behind: s.behind, upstream: s.upstream.is_some(), error: false }
    }

    /// "main  •  3 changes  •  1↓ 2↑" (the parts that apply).
    pub fn summary(&self) -> String {
        if self.error {
            return "unavailable".into();
        }
        let mut v = Vec::new();
        if !self.branch.is_empty() {
            v.push(self.branch.clone());
        }
        v.push(match self.changes {
            0 => "no changes".to_string(),
            1 => "1 change".to_string(),
            n => format!("{n} changes"),
        });
        if self.ahead + self.behind > 0 {
            v.push(format!("{}\u{2193} {}\u{2191}", self.behind, self.ahead));
        }
        v.join("  \u{2022}  ")
    }
}

/// The state of `root` for the overview of the repositories (one `git status`, which takes no
/// lock: `GIT_OPTIONAL_LOCKS=0`).
pub fn stat(root: &Path) -> RepoStat {
    let o = git::run(root, &["status", "-z", "--porcelain=v2", "--branch", "--untracked-files=all"], None, true);
    if !o.ok() {
        return RepoStat { error: true, ..RepoStat::default() };
    }
    RepoStat::from_status(&git::parse_status(&o.text()))
}

/// The states of the repositories of the open folder, read in the background.
#[derive(Default)]
pub struct Stats {
    map: HashMap<String, RepoStat>,
    gen: u64,
    busy: bool,
    /// Asked again while a read was running: it reads again when it ends.
    again: bool,
    /// When the last read ended.
    last: Option<Instant>,
    /// `TIMER_REPOS` is set.
    armed: bool,
}

/// The folders at most `depth` levels under `base` (`base` included) that have a `.git` folder
/// or file (a submodule's or linked worktree's), sorted by path.
pub fn nested(base: &Path, depth: usize) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![(base.to_path_buf(), 0usize)];
    while let Some((dir, d)) = stack.pop() {
        if dir.join(".git").exists() {
            out.push(dir.clone());
            if out.len() >= MAX_REPOS {
                break;
            }
        }
        if d >= depth {
            continue;
        }
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            // symbolic links and junctions aren't followed: they may loop back
            let Ok(ft) = e.file_type() else { continue };
            if !ft.is_dir() || ft.is_symlink() {
                continue;
            }
            let name = e.file_name();
            if SKIP.iter().any(|s| name.eq_ignore_ascii_case(s)) {
                continue;
            }
            stack.push((e.path(), d + 1));
        }
    }
    out.sort_by_key(|p| key(p));
    out
}

/// The repositories of the open folder `base`: the one it is in (which may be in a parent
/// folder) first, then the ones in it and in its subfolders.
pub fn discover(base: &Path) -> Vec<PathBuf> {
    // searched from the real, long path: a short (8.3) one, like `C:\Users\RUNNER~1`, would give
    // paths that don't match git's (the repository would be listed twice)
    let base = real(base);
    let mut v = nested(&base, SCAN_DEPTH);
    if let Some(top) = git::toplevel(&base) {
        v.retain(|p| !same(p, &top));
        v.insert(0, top);
    }
    v
}

/// Compares paths the way Windows does: ignoring case, separators and a trailing separator.
fn key(p: &Path) -> String {
    p.to_string_lossy().replace('/', "\\").trim_end_matches('\\').to_lowercase()
}

pub fn same(a: &Path, b: &Path) -> bool {
    key(a) == key(b)
}

/// `path` is `dir` or inside it.
pub fn within(path: &Path, dir: &Path) -> bool {
    rel_in(path, dir).is_some()
}

/// `path` relative to `dir` ("" for `dir` itself, '/' separated, in `path`'s case), when it is
/// inside it.
fn rel_in(path: &Path, dir: &Path) -> Option<String> {
    let p = path.to_string_lossy().replace('\\', "/");
    let p = p.trim_end_matches('/');
    strip_dir(p, dir.to_string_lossy().replace('\\', "/").trim_end_matches('/')).map(String::from)
}

/// `path` relative to `dir`, both '/' separated, ignoring case; `dir` "" holds every relative path.
fn strip_dir<'a>(path: &'a str, dir: &str) -> Option<&'a str> {
    if dir.is_empty() {
        return Some(path);
    }
    let head = path.get(..dir.len())?;
    if !head.eq_ignore_ascii_case(dir) {
        return None;
    }
    let rest = &path[dir.len()..];
    if rest.is_empty() {
        Some("")
    } else {
        rest.strip_prefix('/')
    }
}

/// A Windows absolute path ("C:/x", "//server/share/x"); relative paths of the folder never are.
fn is_abs(p: &str) -> bool {
    p.starts_with("//") || p.as_bytes().get(1) == Some(&b':')
}

/// The real path with the case of the file system (as git reports paths).
fn real(p: &Path) -> PathBuf {
    std::fs::canonicalize(p).map(crate::cli::simplify).unwrap_or_else(|_| p.to_path_buf())
}

/// Converts between the paths of the open folder and those of the active repository.
#[derive(Clone, Debug)]
pub struct PathMap {
    /// The folder in the repository ("" when it is the root): the repository holds it.
    up: Option<String>,
    /// The repository's root in the folder: the folder holds it.
    down: Option<String>,
    /// The repository's root, '/' separated, for its paths outside the folder.
    root: String,
}

impl Default for PathMap {
    /// The folder is the repository's root (or there is no repository): paths are the same.
    fn default() -> Self {
        PathMap { up: Some(String::new()), down: None, root: String::new() }
    }
}

impl PathMap {
    pub fn new(folder: &Path, root: &Path) -> PathMap {
        let (f, r) = (real(folder), real(root));
        let up = rel_in(&f, &r);
        let down = if up.is_none() { rel_in(&r, &f) } else { None };
        PathMap { up, down, root: r.to_string_lossy().replace('\\', "/").trim_end_matches('/').to_string() }
    }

    /// The repository holds the open folder (git commands run in the folder see its files).
    pub fn folder_in_repo(&self) -> bool {
        self.up.is_some()
    }

    /// The path in the folder of `path` of the repository; a file outside the folder (the
    /// repository is in a parent folder) gets its absolute path, which `Path::join` keeps.
    pub fn to_folder(&self, path: &str) -> String {
        match (&self.up, &self.down) {
            (Some(up), _) if up.is_empty() => path.to_string(),
            (Some(up), _) => strip_dir(path, up).map(String::from).unwrap_or_else(|| format!("{}/{path}", self.root)),
            (None, Some(down)) if path.is_empty() => down.clone(),
            (None, Some(down)) => format!("{down}/{path}"),
            (None, None) => format!("{}/{path}", self.root),
        }
    }

    /// The path in the repository of `path` of the folder (relative, or absolute for a file
    /// outside the folder); None outside the repository.
    pub fn to_repo(&self, path: &str) -> Option<String> {
        if is_abs(path) {
            return strip_dir(&path.replace('\\', "/"), &self.root).map(String::from);
        }
        match (&self.up, &self.down) {
            (Some(up), _) if up.is_empty() => Some(path.to_string()),
            (Some(up), _) if path.is_empty() => Some(up.clone()),
            (Some(up), _) => Some(format!("{up}/{path}")),
            (None, Some(down)) => strip_dir(path, down).map(String::from),
            (None, None) => None,
        }
    }
}

impl App {
    /// Searches the open folder for repositories in the background.
    pub fn discover_repos(&mut self) {
        let Some(base) = self.workspace.clone() else { return };
        self.repos_gen += 1;
        self.repos_busy = true;
        let gen = self.repos_gen;
        let tx = self.tx.clone();
        let hwnd = self.hwnd as isize;
        std::thread::spawn(move || {
            let repos = discover(&base);
            let _ = tx.send(JobResult::Repos { gen, repos });
            post(hwnd);
        });
    }

    pub fn on_repos_found(&mut self, gen: u64, repos: Vec<PathBuf>) {
        if gen != self.repos_gen {
            return;
        }
        self.repos_busy = false;
        let shown = self.repos_section();
        self.repos = repos;
        self.refresh_repo_stats();
        if shown != self.repos_section() {
            self.layout();
        }
        // a folder without a repository of its own works on the first one of its subfolders,
        // as VS Code shows them in Source Control
        if std::mem::take(&mut self.repo_auto) && self.repo.is_none() {
            if let Some(r) = self.repos.first().cloned() {
                self.switch_repo(&r);
                self.layout();
            }
        }
        self.invalidate();
    }

    /// Forgets the repositories' states (another folder is open); reads under way are dropped.
    pub fn reset_repo_stats(&mut self) {
        self.rstats = Stats { gen: self.rstats.gen + 1, ..Stats::default() };
    }

    /// Reads the state of the open folder's repositories other than the active one (whose state
    /// is its status) in the background, for the Repositories section; once at a time.
    pub fn refresh_repo_stats(&mut self) {
        if self.repos.len() < 2 {
            return;
        }
        if self.rstats.busy {
            self.rstats.again = true;
            return;
        }
        let cur = self.root();
        let todo: VecDeque<PathBuf> = self.repos.iter().filter(|r| !cur.as_deref().is_some_and(|c| same(c, r))).cloned().collect();
        self.rstats.busy = true;
        let gen = self.rstats.gen;
        let tx = self.tx.clone();
        let hwnd = self.hwnd as isize;
        std::thread::spawn(move || {
            let todo = Mutex::new(todo);
            std::thread::scope(|sc| {
                for _ in 0..STAT_WORKERS {
                    sc.spawn(|| {
                        while let Some(root) = todo.lock().ok().and_then(|mut q| q.pop_front()) {
                            let stat = stat(&root);
                            let _ = tx.send(JobResult::RepoStat { gen, root: Some(root), stat });
                            post(hwnd);
                        }
                    });
                }
            });
            let _ = tx.send(JobResult::RepoStat { gen, root: None, stat: RepoStat::default() });
            post(hwnd);
        });
    }

    /// Files of the folder changed, or the window was activated (the repositories may have
    /// changed in other programs): reads the repositories' states again, at most once per
    /// `STAT_QUIET` after the previous read; a later one waits for `TIMER_REPOS`.
    pub fn repo_stats_soon(&mut self) {
        if self.repos.len() < 2 {
            return;
        }
        if self.rstats.busy {
            self.rstats.again = true;
            return;
        }
        let wait = self.rstats.last.map(|t| STAT_QUIET.saturating_sub(t.elapsed())).unwrap_or_default();
        if wait.is_zero() {
            self.refresh_repo_stats();
        } else if !self.rstats.armed {
            self.rstats.armed = true;
            unsafe {
                SetTimer(self.hwnd, TIMER_REPOS, wait.as_millis().max(1) as u32, None);
            }
        }
    }

    /// `TIMER_REPOS`: the wait of `repo_stats_soon` is over.
    pub fn repo_stats_timer(&mut self) {
        unsafe {
            KillTimer(self.hwnd, TIMER_REPOS);
        }
        self.rstats.armed = false;
        self.refresh_repo_stats();
    }

    /// A repository's state, or the end of a read (`root` None).
    pub fn on_repo_stat(&mut self, gen: u64, root: Option<PathBuf>, stat: RepoStat) {
        if gen != self.rstats.gen {
            return;
        }
        match root {
            Some(r) => {
                if self.rstats.map.insert(key(&r), stat.clone()) != Some(stat) && self.repos_section() {
                    self.invalidate();
                }
            }
            None => {
                self.rstats.busy = false;
                self.rstats.last = Some(Instant::now());
                if std::mem::take(&mut self.rstats.again) {
                    self.repo_stats_soon();
                }
            }
        }
    }

    /// The state of repository `r`: the active one's comes from its status.
    pub fn repo_stat(&self, r: &Path) -> Option<RepoStat> {
        if let Some(repo) = self.repo.as_ref().filter(|x| same(&x.root, r)) {
            if repo.loaded {
                return Some(RepoStat::from_status(&repo.status));
            }
        }
        self.rstats.map.get(&key(r)).cloned()
    }

    /// The Repositories section shows above Changes: the open folder has more than one
    /// repository (VS Code's Source Control Repositories view).
    pub fn repos_section(&self) -> bool {
        self.repos.len() > 1
    }

    /// Rows of the Repositories section: the repositories it lists, and whether a last row
    /// opens the others.
    pub fn repos_rows(&self) -> (usize, bool) {
        let n = self.repos.len();
        if n > SECTION_ROWS {
            (SECTION_ROWS - 1, true)
        } else {
            (n, false)
        }
    }

    pub fn toggle_repos_section(&mut self) {
        self.st.repos_open = !self.st.repos_open;
        self.st.save();
        self.layout();
    }

    /// A row of the Repositories section was clicked: its repository becomes the active one.
    pub fn repo_row_click(&mut self, i: usize) {
        let Some(r) = self.repos.get(i).cloned() else { return };
        if !self.root().is_some_and(|c| same(&c, &r)) {
            self.switch_repo(&r);
        }
    }

    /// The tooltip of row `i` of the Repositories section.
    pub fn repo_row_tip(&self, i: usize) -> Option<String> {
        let r = self.repos.get(i)?;
        let mut s = r.display().to_string();
        if let Some(st) = self.repo_stat(r) {
            s += &format!("\n{}", st.summary());
            if !st.error && !st.upstream && !st.branch.is_empty() {
                s += "  \u{2022}  no upstream branch";
            }
        }
        if self.root().is_some_and(|c| same(&c, r)) {
            s += "\nActive repository";
        } else {
            s += "\nClick to make it the active repository";
        }
        Some(s)
    }

    /// Other repositories of the open folder to switch to.
    pub fn can_switch_repo(&self) -> bool {
        match self.repo {
            Some(_) => self.repos.len() > 1,
            None => !self.repos.is_empty(),
        }
    }

    /// The path in the open folder of `path` of the active repository (see `PathMap`).
    pub fn folder_path(&self, path: &str) -> String {
        self.pmap.to_folder(path)
    }

    /// The path in the active repository of `path` of the open folder (see `PathMap`).
    pub fn repo_path(&self, path: &str) -> Option<String> {
        self.repo.as_ref()?;
        self.pmap.to_repo(path)
    }

    /// The active repository holds the open folder: git lists the folder's files.
    pub fn folder_in_repo(&self) -> bool {
        self.repo.is_some() && self.pmap.folder_in_repo()
    }

    /// The file of tab key `key` ("file:<path>", "change:<group>:<path>") as a path of the
    /// open folder.
    pub fn key_file(&self, key: &str) -> Option<String> {
        if let Some(p) = key.strip_prefix("file:") {
            return Some(p.to_string());
        }
        key.strip_prefix("change:").and_then(|k| k.split_once(':')).map(|(_, p)| self.folder_path(p))
    }

    /// The file a file or diff view shows, as a path of the open folder (a diff's path is the
    /// repository's).
    pub fn view_file(&self, v: &MainView) -> Option<String> {
        match v {
            MainView::Diff(d) if !d.path.is_empty() => Some(self.folder_path(&d.path)),
            MainView::File(f) if !f.path.is_empty() => Some(f.path.clone()),
            _ => None,
        }
    }

    /// "Git: Switch Repository...": picks the repository Source Control works on among those
    /// of the open folder; the folder stays open.
    pub fn pick_repo(&mut self) {
        let Some(base) = self.workspace.clone() else {
            self.info("There are no available repositories. Open a folder first.");
            return;
        };
        // the repositories found so far, searched again in the background (not here: a big
        // folder or a network share would freeze the window): some may have been cloned or
        // deleted since
        let searching = self.repos_busy;
        self.discover_repos();
        if self.repos.is_empty() {
            if searching {
                self.info(format!("Searching for git repositories in '{}'...", base.display()));
            } else {
                self.info(format!("No git repositories were found in '{}' or its parent folders.", base.display()));
            }
            return;
        }
        let cur = self.root();
        let items: Vec<PickItem> = self
            .repos
            .iter()
            .map(|r| {
                let name = r.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| r.display().to_string());
                let open = cur.as_deref().is_some_and(|c| same(c, r));
                // where it is: the open folder, a parent folder or a subfolder
                let place = match rel_in(r, &real(&base)) {
                    Some(p) if p.is_empty() => "open folder".to_string(),
                    Some(p) => p,
                    None => format!("parent folder: {}", r.display()),
                };
                let mut desc = place;
                if let Some(st) = self.repo_stat(r) {
                    desc = format!("{desc}  \u{2022}  {}", st.summary());
                }
                if open {
                    desc += "  \u{2022}  active";
                }
                pi(name, desc, '\u{E8D4}', r.display().to_string())
            })
            .collect();
        self.pick("Select a repository for Source Control", items, |app, it| {
            let p = PathBuf::from(&it.data);
            if !app.root().is_some_and(|c| same(&c, &p)) {
                app.switch_repo(&p);
            }
        });
    }

    /// Makes `root` the repository Source Control works on, keeping the open folder, its
    /// Explorer, Search and file tabs; the tabs of the previous repository (changes, commits)
    /// close.
    pub fn switch_repo(&mut self, root: &Path) {
        let is_repo_tab = |key: &str, v: &MainView| !key.starts_with("file:") && !matches!(v, MainView::Terminal(_));
        let mut dirty = Vec::new();
        for (g, i) in self.all_tabs() {
            let t = &self.group_tabs(g)[i];
            if self.group_tab_dirty(g, i) && is_repo_tab(&t.key, self.group_view(g, i)) {
                dirty.push(t.key.clone());
            }
        }
        if !dirty.is_empty() {
            let r = root.to_path_buf();
            self.confirm_unsaved(dirty, move |a| {
                a.switch_repo(&r);
                a.layout();
            });
            return;
        }
        let top = match git::toplevel_or_err(root) {
            Ok(t) => t,
            Err(why) => {
                let msg = why.lines().find(|l| !l.trim().is_empty()).unwrap_or("not a git repository").trim().to_string();
                self.error(format!("Unable to open the repository '{}': {msg}", root.display()));
                return;
            }
        };
        self.each_group(|a| {
            for k in (0..a.tabs.len()).rev() {
                let key = a.tabs[k].key.clone();
                if is_repo_tab(&key, a.tab_view(k)) {
                    a.close_tab_now(k);
                }
            }
        });
        // the repository left keeps its last state in the overview until it is read again
        if let Some(r) = self.repo.as_ref().filter(|r| r.loaded) {
            self.rstats.map.insert(key(&r.root), RepoStat::from_status(&r.status));
        }
        self.activate_repo(top);
        self.refresh_repo_stats();
        self.layout();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Temp(PathBuf);

    impl Temp {
        fn new(name: &str) -> Temp {
            let p = std::env::temp_dir().join(format!("devdeck-repos-{}-{}", name, std::process::id()));
            let _ = std::fs::remove_dir_all(&p);
            std::fs::create_dir_all(&p).unwrap();
            // the real, long path: the temp folder may be a short (8.3) one, like
            // `C:\Users\RUNNER~1\...` on CI, and the repositories are found with their long paths
            Temp(real(&p))
        }
        fn repo(&self, rel: &str) -> PathBuf {
            let p = self.0.join(rel);
            std::fs::create_dir_all(&p).unwrap();
            git::exec(&p, &["init", "-q"]).unwrap();
            p
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn names(base: &Path, v: &[PathBuf]) -> Vec<String> {
        v.iter().map(|p| p.strip_prefix(base).map(|r| r.to_string_lossy().replace('\\', "/")).unwrap_or_else(|_| p.display().to_string())).collect()
    }

    #[test]
    fn finds_nested_repositories_within_the_depth() {
        let t = Temp::new("nested");
        t.repo("a");
        t.repo("b/c");
        t.repo("d/e/f");
        t.repo("d/e/f/g/h");
        // a `.git` file (submodule, linked worktree) counts too
        std::fs::create_dir_all(t.0.join("w")).unwrap();
        std::fs::write(t.0.join("w/.git"), "gitdir: ../x").unwrap();
        // skipped folders
        t.repo("node_modules/pkg");
        t.repo("target/out");
        std::fs::create_dir_all(t.0.join("plain/folder")).unwrap();
        assert_eq!(names(&t.0, &nested(&t.0, SCAN_DEPTH)), ["a", "b/c", "d/e/f", "w"]);
        assert_eq!(names(&t.0, &nested(&t.0, 1)), ["a", "w"]);
    }

    #[test]
    fn discovers_the_parent_repository_first() {
        let t = Temp::new("parent");
        let top = t.repo("top");
        t.repo("top/sub/inner");
        std::fs::create_dir_all(top.join("sub/other")).unwrap();
        // opened in a subfolder: the repository of its parent folder, then the ones inside
        let base = top.join("sub");
        let found = discover(&base);
        assert_eq!(found.len(), 2);
        // the temp folder may be a short (8.3) path, like `C:\Users\RUNNER~1\...` on CI: the
        // repositories are found with their real paths
        let top = real(&top);
        assert!(same(&found[0], &top), "{found:?}");
        assert!(same(&found[1], &top.join("sub/inner")), "{found:?}");
        // opened at the root: listed once
        let found = discover(&top);
        assert_eq!(found.len(), 2);
        assert!(same(&found[0], &top), "{found:?}");
    }

    /// The short (8.3) path of `p`, when the volume has them.
    fn short(p: &Path) -> Option<PathBuf> {
        use std::os::windows::process::CommandExt;
        // raw: cmd doesn't read the `\"` Rust would quote the path with
        let o = std::process::Command::new("cmd").raw_arg(format!("/c for %I in (\"{}\") do @echo %~sI", p.display())).output().ok()?;
        let s = String::from_utf8_lossy(&o.stdout).trim().to_string();
        (!s.is_empty() && s.contains('~')).then(|| PathBuf::from(s))
    }

    #[test]
    fn discovers_a_folder_opened_by_its_short_path_once() {
        let t = Temp::new("short-path-of-a-long-folder-name");
        let top = t.repo("top-with-a-long-name");
        t.repo("top-with-a-long-name/inner-with-a-long-name");
        let Some(s) = short(&top) else { return };
        let found = discover(&s);
        // the repository git finds (long path) and the folder walked (short path) are the same one
        assert_eq!(found.len(), 2, "{found:?}");
        assert!(same(&found[0], &real(&top)), "{found:?}");
        assert!(same(&found[1], &real(&top).join("inner-with-a-long-name")), "{found:?}");
    }

    #[test]
    fn folder_without_repository_lists_its_subfolders_only() {
        let t = Temp::new("plain");
        t.repo("one");
        t.repo("two");
        // the temp folder may be in a repository itself only on unusual machines
        if git::toplevel(&t.0).is_none() {
            assert_eq!(names(&t.0, &discover(&t.0)), ["one", "two"]);
        }
    }

    #[test]
    fn maps_paths_between_folder_and_repository() {
        let t = Temp::new("map");
        let top = t.repo("top");
        std::fs::create_dir_all(top.join("sub/dir")).unwrap();
        let inner = t.repo("top/sub/inner");

        // the folder is the repository's root: paths are the same
        let m = PathMap::new(&top, &top);
        assert!(m.folder_in_repo());
        assert_eq!(m.to_folder("a/b.rs"), "a/b.rs");
        assert_eq!(m.to_repo("a/b.rs").as_deref(), Some("a/b.rs"));

        // the repository is in a parent folder of the open folder
        let m = PathMap::new(&top.join("sub"), &top);
        assert!(m.folder_in_repo());
        assert_eq!(m.to_folder("sub/dir/x.rs"), "dir/x.rs");
        assert_eq!(m.to_repo("dir/x.rs").as_deref(), Some("sub/dir/x.rs"));
        assert_eq!(m.to_repo("").as_deref(), Some("sub"));
        // a file of the repository outside the folder: its absolute path, which maps back
        let out = m.to_folder("README.md");
        assert!(is_abs(&out) && out.ends_with("/top/README.md"), "{out}");
        assert!(top.join("sub").join(&out).ends_with("README.md"));
        assert_eq!(m.to_repo(&out).as_deref(), Some("README.md"));
        // the folder's name in another case (typed by hand) still maps
        let m2 = PathMap::new(&PathBuf::from(top.join("SUB").to_string_lossy().to_string()), &top);
        assert_eq!(m2.to_folder("sub/x.rs"), "x.rs");

        // the repository is in a subfolder of the open folder
        let m = PathMap::new(&top.join("sub"), &inner);
        assert!(!m.folder_in_repo());
        assert_eq!(m.to_folder("src/x.rs"), "inner/src/x.rs");
        assert_eq!(m.to_folder(""), "inner");
        assert_eq!(m.to_repo("inner/src/x.rs").as_deref(), Some("src/x.rs"));
        assert_eq!(m.to_repo("dir/y.rs"), None);
        assert_eq!(m.to_repo("innerx/y.rs"), None);
    }

    #[test]
    fn discovers_a_folder_opened_through_a_junction_once() {
        use std::os::windows::process::CommandExt;
        let t = Temp::new("junction");
        let top = t.repo("top");
        t.repo("top/inner");
        let link = t.0.join("link");
        // a junction needs no rights, unlike a symbolic link
        let ok = std::process::Command::new("cmd").raw_arg(format!("/c mklink /J \"{}\" \"{}\"", link.display(), top.display())).output().is_ok_and(|o| o.status.success());
        if !ok {
            return;
        }
        // git and the folder walk both give the junction's target: each repository once
        let found = discover(&link);
        assert_eq!(found.len(), 2, "{found:?}");
        assert!(same(&found[0], &top), "{found:?}");
        assert!(same(&found[1], &top.join("inner")), "{found:?}");
    }

    #[test]
    fn reads_the_state_of_a_repository() {
        let t = Temp::new("stat");
        let r = t.repo("one");
        std::fs::write(r.join("a.txt"), "a").unwrap();
        std::fs::write(r.join("b.txt"), "b").unwrap();
        let st = stat(&r);
        assert!(!st.error);
        assert_eq!(st.changes, 2);
        assert!(!st.upstream);
        // a folder that isn't a repository (any more)
        let gone = stat(&t.0.join("missing"));
        assert!(gone.error);
        assert_eq!(gone.summary(), "unavailable");
    }

    #[test]
    fn summarizes_the_state_of_a_repository() {
        let mut st = RepoStat { branch: "main".into(), ..RepoStat::default() };
        assert_eq!(st.summary(), "main  \u{2022}  no changes");
        st.changes = 1;
        assert_eq!(st.summary(), "main  \u{2022}  1 change");
        st.changes = 3;
        st.ahead = 2;
        st.behind = 1;
        assert_eq!(st.summary(), "main  \u{2022}  3 changes  \u{2022}  1\u{2193} 2\u{2191}");
        // a detached HEAD shows its short commit id
        let s = git::Status { head: Some("0123456789abcdef".into()), ..git::Status::default() };
        assert_eq!(RepoStat::from_status(&s).branch, "01234567");
    }

    #[test]
    fn paths_compare_like_windows() {
        assert!(same(Path::new(r"C:\Dev\Repo"), Path::new("c:/dev/repo/")));
        assert!(within(Path::new(r"C:\dev\repo\src"), Path::new(r"c:\DEV\repo")));
        assert!(within(Path::new(r"C:\dev\repo"), Path::new(r"C:\dev\repo\")));
        assert!(!within(Path::new(r"C:\dev\repo2"), Path::new(r"C:\dev\repo")));
    }
}
