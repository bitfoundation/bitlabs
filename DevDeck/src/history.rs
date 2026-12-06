//! Graph extras modeled on VS Code's Source Control Graph (`scm.graph.*`): searching the graph,
//! the branch filter (the "history item references" picker), the Incoming / Outgoing Changes
//! nodes, and comparing references (a file list of the changes between two refs, or between a
//! ref and the working tree, shown in the commit view).

use std::collections::HashMap;
use std::path::Path;

use crate::app::*;
use crate::branches::{full_ref, ref_arg, ref_arg_of};
use crate::git::{self, Commit, RefKind};
use crate::ui::Menu;
use crate::win::MenuItem;

/// Hashes of the synthetic Incoming / Outgoing Changes nodes (never valid object names).
pub const INCOMING: &str = "~incoming-changes";
pub const OUTGOING: &str = "~outgoing-changes";

pub fn is_synthetic(c: &Commit) -> bool {
    c.hash == INCOMING || c.hash == OUTGOING
}

#[derive(Default)]
pub struct GraphState {
    /// The search the Graph shows the results of (a flat list without lanes), if any.
    pub search: Option<String>,
    /// The one ref the Graph shows ("H:main", "R:origin/x", "T:v1"); None shows Auto or All.
    pub filter: Option<String>,
}

/// What a commit view compares, when it isn't a commit: `CommitView::parent` is the left side.
pub struct Compare {
    /// Shown under the title ("main ↔ feature").
    pub desc: String,
    /// The right side; None is the working tree.
    pub right: Option<String>,
    /// Appended to the titles of the file diffs.
    pub label: String,
}

/// Whether `q` can be (a prefix of) a commit hash.
fn is_hash_prefix(q: &str) -> bool {
    (4..=40).contains(&q.len()) && q.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Merges search results: the commit whose hash starts with the query first, then the message
/// and author matches by date (newest first), without duplicates, at most `limit`.
pub fn merge_results(by_hash: Vec<Commit>, a: Vec<Commit>, b: Vec<Commit>, limit: usize) -> (Vec<Commit>, bool) {
    let mut rest: Vec<Commit> = a.into_iter().chain(b).collect();
    // stable: commits of the same date keep git's order
    rest.sort_by_key(|x| std::cmp::Reverse(x.date));
    let mut seen = std::collections::HashSet::new();
    let mut out: Vec<Commit> = by_hash.into_iter().chain(rest).filter(|c| seen.insert(c.hash.clone())).collect();
    let more = out.len() > limit;
    out.truncate(limit);
    (out, more)
}

/// Searches the history of `refs` for commits whose message or author (name or email) contains
/// `q` (ignoring case), or whose hash starts with it. git ANDs `--grep` with `--author`, so they
/// run as two queries that are merged.
pub fn search_log(root: &Path, refs: &[String], q: &str, limit: usize) -> (Vec<Commit>, bool) {
    let mut args = vec!["-i".to_string(), "-F".into(), format!("--grep={q}")];
    args.extend(refs.iter().cloned());
    let (msg, more1) = git::log(root, &args, 0, limit);
    args[2] = format!("--author={q}");
    let (author, more2) = git::log(root, &args, 0, limit);
    let mut by_hash = Vec::new();
    if is_hash_prefix(q) {
        let ql = q.to_ascii_lowercase();
        let (c, _) = git::log(root, &["--no-walk".to_string(), ql.clone()], 0, 1);
        by_hash.extend(c.into_iter().filter(|c| c.hash.starts_with(&ql)));
    }
    let (out, more) = merge_results(by_hash, msg, author, limit);
    (out, more || more1 || more2)
}

/// Index of the merge base of `a` and `b` among `commits` (in topological order, so children
/// come before their parents): the first commit reachable from both.
pub fn merge_base_in(commits: &[Commit], a: &str, b: &str) -> Option<usize> {
    let mut mark: HashMap<&str, u8> = HashMap::new();
    *mark.entry(a).or_default() |= 1;
    *mark.entry(b).or_default() |= 2;
    for (i, c) in commits.iter().enumerate() {
        let m = mark.get(c.hash.as_str()).copied().unwrap_or(0);
        if m == 3 {
            return Some(i);
        }
        if m != 0 {
            for p in &c.parents {
                *mark.entry(p.as_str()).or_default() |= m;
            }
        }
    }
    None
}

fn node(hash: &str, parent: &str, subject: &str, who: &str) -> Commit {
    Commit { hash: hash.into(), parents: vec![parent.into()], author: who.into(), email: String::new(), date: 0, message: subject.into(), refs: Vec::new() }
}

/// Inserts the synthetic nodes like VS Code: "Incoming Changes" right above the merge base of
/// HEAD and its upstream (with the merge base as parent, so it gets a lane that joins there),
/// and "Outgoing Changes" right above HEAD. A node whose anchor isn't loaded yet is left out.
pub fn insert_change_nodes(commits: &mut Vec<Commit>, head: &str, up_sha: &str, upstream: &str, branch: &str, incoming: bool, outgoing: bool) {
    if incoming {
        if let Some(mb) = merge_base_in(commits, head, up_sha) {
            if commits[mb].hash != up_sha {
                let p = commits[mb].hash.clone();
                commits.insert(mb, node(INCOMING, &p, "Incoming Changes", upstream));
            }
        }
    }
    if outgoing && head != up_sha {
        if let Some(hi) = commits.iter().position(|c| c.hash == head) {
            commits.insert(hi, node(OUTGOING, head, "Outgoing Changes", branch));
        }
    }
}

impl App {
    /// The revisions the Graph loads: the picked ref, all refs, or HEAD and its upstream (Auto).
    pub fn graph_log_refs(&mut self) -> Vec<String> {
        let Some(repo) = &self.repo else { return Vec::new() };
        // a picked ref that was deleted falls back to Auto / All
        if let Some(f) = &self.hist.filter {
            let (kind, name) = (f.get(..2).unwrap_or(""), f.get(2..).unwrap_or(""));
            match repo.refs.iter().find(|r| r.name == name && kind == ref_prefix(r.kind)) {
                Some(r) => return vec![full_ref(r.kind, &r.name)],
                None => self.hist.filter = None,
            }
        }
        if self.st.graph_all {
            vec!["--branches".into(), "--remotes".into(), "--tags".into(), "HEAD".into()]
        } else {
            let mut v = vec!["HEAD".to_string()];
            if let Some(u) = &repo.status.upstream {
                v.push(format!("refs/remotes/{u}"));
            }
            v
        }
    }

    /// Label of the Graph's branch filter button.
    pub fn graph_filter_label(&self) -> String {
        match &self.hist.filter {
            Some(f) => f.get(2..).unwrap_or("").to_string(),
            None if self.st.graph_all => "All".into(),
            None => "Auto".into(),
        }
    }

    fn reload_graph(&mut self) {
        self.log_key.clear();
        self.graph_sel = None;
        self.scroll[Area::Graph as usize] = 0;
        self.load_log(false);
        self.invalidate();
    }

    /// The branch filter of the Graph (VS Code's history item references picker): Auto (the
    /// current branch and its upstream), All, or one branch, remote branch or tag.
    pub fn pick_graph_refs(&mut self) {
        let mut items = vec![pi("Auto", "The current branch and its upstream", '\u{E8FD}', "auto"), pi("All", "All branches, remote branches and tags", '\u{E8FD}', "all")];
        items.extend(self.ref_items(true, true, true, false));
        self.pick("Select the branches, remote branches or tags to show in the Graph", items, |app, it| {
            match it.data.as_str() {
                "auto" | "all" => {
                    app.hist.filter = None;
                    app.st.graph_all = it.data == "all";
                    app.st.save();
                }
                d => app.hist.filter = Some(d.to_string()),
            }
            app.reload_graph();
        });
    }

    /// Git: Search Graph... (by commit message, author or hash).
    pub fn search_graph(&mut self) {
        if self.repo.is_none() {
            return;
        }
        let cur = self.hist.search.clone().unwrap_or_default();
        self.input("Search the Graph by commit message, author or commit ID", &cur, |app, q| {
            let q = q.trim().to_string();
            app.set_graph_search(if q.is_empty() { None } else { Some(q) });
        });
    }

    pub fn set_graph_search(&mut self, q: Option<String>) {
        if q == self.hist.search {
            return;
        }
        if q.is_some() && !self.st.graph_open {
            self.toggle_graph_section();
        }
        self.hist.search = q;
        // the old list would otherwise show under the "Searching..." of the new one
        self.commits.clear();
        self.graph_rows.clear();
        self.has_more = false;
        self.reload_graph();
    }

    /// Puts the Incoming / Outgoing Changes nodes into the loaded commits (after removing the
    /// old ones), keeping the selected row selected.
    pub fn place_change_nodes(&mut self) {
        let sel = self.graph_sel.and_then(|i| self.commits.get(i)).map(|c| c.hash.clone());
        self.commits.retain(|c| !is_synthetic(c));
        if let (Some(r), None, None) = (&self.repo, &self.hist.search, &self.hist.filter) {
            let s = &r.status;
            if let (Some(head), Some(up)) = (&s.head, &s.upstream) {
                // a remote branch, or a local branch (`git branch --track a main`)
                let up_sha = r.refs.iter().filter(|x| x.kind != RefKind::Tag && &x.name == up).min_by_key(|x| x.kind != RefKind::Remote).map(|x| x.sha.clone());
                if let Some(up_sha) = up_sha {
                    let branch = s.branch.clone().unwrap_or_else(|| "HEAD".into());
                    insert_change_nodes(&mut self.commits, head, &up_sha, up, &branch, s.behind > 0, s.ahead > 0);
                }
            }
        }
        if let Some(h) = sel {
            self.graph_sel = self.commits.iter().position(|c| c.hash == h);
        }
    }

    /// Opens a Graph row: a commit, or the files of the Incoming / Outgoing Changes.
    pub fn open_graph_item(&mut self, c: Commit, pin: bool) {
        let Some(up) = self.status().and_then(|s| s.upstream.clone()) else {
            if !is_synthetic(&c) {
                self.open_commit(c, None, pin);
            }
            return;
        };
        let up_ref = self.upstream_ref(&up);
        match c.hash.as_str() {
            // like VS Code: the changes between the merge base and the other side
            INCOMING => self.open_compare("Incoming Changes", &format!("HEAD \u{2194} {up}"), "HEAD".into(), Some(up_ref), true, &up, pin),
            OUTGOING => self.open_compare("Outgoing Changes", &format!("{up} \u{2194} HEAD"), up_ref, Some("HEAD".into()), true, "HEAD", pin),
            _ => self.open_commit(c, None, pin),
        }
    }

    /// The full name of upstream `up` (a remote branch, or a local branch).
    fn upstream_ref(&self, up: &str) -> String {
        let refs = self.repo.as_ref().map(|r| r.refs.as_slice()).unwrap_or(&[]);
        if refs.iter().any(|r| r.kind == RefKind::Remote && r.name == up) {
            full_ref(RefKind::Remote, up)
        } else {
            full_ref(RefKind::Head, up)
        }
    }

    /// Shows the files that differ between `left` and `right` (None: the working tree) as a
    /// commit view whose files open read-only diffs. With `merge_base`, the left side is the
    /// merge base of the two (`git diff left...right`).
    #[allow(clippy::too_many_arguments)]
    pub fn open_compare(&mut self, title: &str, desc: &str, left: String, right: Option<String>, merge_base: bool, label: &str, pin: bool) {
        let Some(root) = self.root() else { return };
        let key = format!("compare:{left}{}{}", if merge_base { "..." } else { ".." }, right.as_deref().unwrap_or(""));
        // a tab that already shows it is loaded again: the refs may have moved
        self.open_tab(key, pin);
        self.view_gen += 1;
        let gen = self.view_gen;
        self.mark_tab_gen(gen);
        self.view = MainView::Loading(title.to_string());
        let commit = Commit { hash: label.to_string(), parents: Vec::new(), author: String::new(), email: String::new(), date: 0, message: title.to_string(), refs: Vec::new() };
        let compare = Compare { desc: desc.to_string(), right, label: label.to_string() };
        let tx = self.tx.clone();
        let hwnd = self.hwnd as isize;
        let title = title.to_string();
        std::thread::spawn(move || {
            let view = match compare_files(&root, &left, compare.right.as_deref(), merge_base) {
                Ok((files, left)) => MainView::Commit(CommitView { commit, files, parent: Some(left), sel: None, stash: None, compare: Some(compare) }),
                Err(e) => MainView::Message(title, e),
            };
            let _ = tx.send(JobResult::View { gen, view, keep_scroll: false });
            post(hwnd);
        });
        self.invalidate();
    }

    /// "Compare with..." items of a context menu, for `arg` (a commit or a ref, as git takes it)
    /// shown as `label`.
    pub fn compare_menu_items(&mut self, m: &mut Menu, v: &mut Vec<MenuItem>, arg: String, label: String, is_current: bool) {
        let cur = self.status().and_then(|s| s.branch.clone());
        let refs = self.repo.as_ref().map(|r| r.refs.clone()).unwrap_or_default();
        v.push(MenuItem::Sep);
        let (a1, l1) = (arg.clone(), label.clone());
        let cur_arg = cur.as_ref().map(|c| ref_arg(&refs, RefKind::Head, c)).unwrap_or_else(|| "HEAD".into());
        let cur_label = cur.unwrap_or_else(|| "HEAD".into());
        v.push(m.it_if("Compare with Current Branch", !is_current, move |a| {
            a.open_compare(&format!("{l1} \u{2194} {cur_label}"), &format!("Changes from '{l1}' to '{cur_label}'"), a1, Some(cur_arg), false, &cur_label, true)
        }));
        let (a2, l2) = (arg.clone(), label.clone());
        v.push(m.it("Compare with Working Tree", move |a| a.open_compare(&format!("{l2} \u{2194} Working Tree"), &format!("Changes from '{l2}' to the working tree"), a2, None, false, "Working Tree", true)));
        v.push(m.it("Compare with...", move |a| a.compare_with_pick(arg, label)));
    }

    /// Compare with...: picks the ref to compare `arg` with (or the working tree).
    pub fn compare_with_pick(&mut self, arg: String, label: String) {
        let mut items = vec![pi("Working Tree", "The files on disk", '\u{E8B7}', "W:")];
        items.extend(self.ref_items(true, true, true, false));
        self.pick(&format!("Select a reference to compare '{label}' with"), items, move |app, it| {
            let refs = app.repo.as_ref().map(|r| r.refs.clone()).unwrap_or_default();
            if it.data == "W:" {
                app.open_compare(&format!("{label} \u{2194} Working Tree"), &format!("Changes from '{label}' to the working tree"), arg, None, false, "Working Tree", true);
            } else {
                let other = it.data[2..].to_string();
                app.open_compare(&format!("{label} \u{2194} {other}"), &format!("Changes from '{label}' to '{other}'"), arg, Some(ref_arg_of(&refs, &it.data)), false, &other, true);
            }
        });
    }

    /// Git: Compare References...: picks the two refs.
    pub fn compare_refs(&mut self) {
        let items = self.ref_items(true, true, true, false);
        if items.is_empty() {
            return;
        }
        self.pick("Select a reference to compare", items, |app, it| {
            let refs = app.repo.as_ref().map(|r| r.refs.clone()).unwrap_or_default();
            app.compare_with_pick(ref_arg_of(&refs, &it.data), it.data[2..].to_string());
        });
    }

    /// Tooltip of an Incoming / Outgoing Changes node.
    pub fn change_node_tooltip(&self, c: &Commit) -> String {
        let (ahead, behind) = self.status().map(|s| (s.ahead, s.behind)).unwrap_or((0, 0));
        let s = |n: u32| if n == 1 { "" } else { "s" };
        if c.hash == INCOMING {
            format!("Incoming Changes\n\n{behind} commit{} on '{}' that '{}' doesn't have.\nClick to see the changed files.", s(behind), c.author, self.status().and_then(|s| s.branch.clone()).unwrap_or_else(|| "HEAD".into()))
        } else {
            format!("Outgoing Changes\n\n{ahead} commit{} on '{}' that its upstream doesn't have.\nClick to see the changed files.", s(ahead), c.author)
        }
    }

    /// Context menu of an Incoming / Outgoing Changes node.
    pub fn change_node_menu(&mut self, c: Commit, m: &mut Menu) -> Vec<MenuItem> {
        let c2 = c.clone();
        let mut v = vec![m.it("Open Changes\tEnter", move |a| a.open_graph_item(c2, true)), MenuItem::Sep];
        if c.hash == INCOMING {
            v.push(m.cmd("Pull", Cmd::Pull));
            v.push(m.cmd("Fetch", Cmd::Fetch));
        } else {
            v.push(m.cmd("Push", Cmd::Push));
        }
        v
    }
}

fn ref_prefix(k: RefKind) -> &'static str {
    match k {
        RefKind::Head => "H:",
        RefKind::Remote => "R:",
        RefKind::Tag => "T:",
    }
}

/// The files that differ between `left` and `right` (None: the working tree), and the left
/// side used (the merge base with `merge_base`).
pub fn compare_files(root: &Path, left: &str, right: Option<&str>, merge_base: bool) -> Result<(Vec<git::FileChange>, String), String> {
    let left = if merge_base {
        let o = git::run(root, &["merge-base", left, right.unwrap_or("HEAD")], None, false);
        let mb = o.text().trim().to_string();
        if !o.ok() || mb.is_empty() {
            return Err(format!("'{left}' and '{}' have no common ancestor.", right.unwrap_or("HEAD")));
        }
        mb
    } else {
        left.to_string()
    };
    let mut a = vec!["diff", "--name-status", "-z", "-M", &left];
    if let Some(r) = right {
        a.push(r);
    }
    a.push("--");
    let o = git::run(root, &a, None, false);
    if !o.ok() {
        return Err(o.text().trim().to_string());
    }
    Ok((git::parse_name_status(&o.text()), left))
}

/// The git arguments of a file's diff in a comparison: `diff <left> [<right>] -- [orig] path`.
pub fn compare_diff_args(ctx: &str, left: &str, right: Option<&str>, f: &git::FileChange) -> Vec<String> {
    let mut a: Vec<String> = vec!["--literal-pathspecs".into(), "diff".into(), "--no-color".into(), "--no-ext-diff".into(), "-M".into(), ctx.into(), left.into()];
    if let Some(r) = right {
        a.push(r.into());
    }
    a.push("--".into());
    if let Some(o) = &f.orig {
        a.push(o.clone());
    }
    a.push(f.path.clone());
    a
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(h: &str, p: &[&str], date: i64) -> Commit {
        Commit { hash: h.into(), parents: p.iter().map(|s| s.to_string()).collect(), author: String::new(), email: String::new(), date, message: String::new(), refs: Vec::new() }
    }

    fn hashes(v: &[Commit]) -> Vec<&str> {
        v.iter().map(|c| c.hash.as_str()).collect()
    }

    #[test]
    fn merge_base_and_change_nodes() {
        // HEAD h (ahead 1) and upstream u (behind 2) fork at m
        let mut v = vec![c("u", &["u1"], 5), c("u1", &["m"], 4), c("h", &["m"], 3), c("m", &["r"], 2), c("r", &[], 1)];
        assert_eq!(merge_base_in(&v, "h", "u"), Some(3));
        assert_eq!(merge_base_in(&v, "h", "missing"), None);
        insert_change_nodes(&mut v, "h", "u", "origin/main", "main", true, true);
        assert_eq!(hashes(&v), ["u", "u1", OUTGOING, "h", INCOMING, "m", "r"]);
        assert_eq!(v[4].parents, ["m"]);
        assert_eq!(v[2].parents, ["h"]);
        // the lanes still work out: every lane ends, the incoming node joins the merge base
        let rows = crate::graph::compute(&v, Some("main"), Some("origin/main"), Some("h"));
        assert!(rows.last().unwrap().output.is_empty());
        assert_eq!(rows[4].output.iter().filter(|l| l.id == "m").count(), 3);
        assert_eq!(rows[4].output.last().unwrap().color, crate::graph::COLOR_REMOTE);
        // up to date with the upstream: no nodes
        let mut v = vec![c("h", &["r"], 2), c("r", &[], 1)];
        insert_change_nodes(&mut v, "h", "h", "origin/main", "main", false, false);
        assert_eq!(v.len(), 2);
        // only ahead: the merge base is the upstream itself, so no incoming node
        let mut v = vec![c("h", &["u"], 2), c("u", &[], 1)];
        insert_change_nodes(&mut v, "h", "u", "origin/main", "main", true, true);
        assert_eq!(hashes(&v), [OUTGOING, "h", "u"]);
    }

    #[test]
    fn search_results_merge() {
        let (v, more) = merge_results(vec![c("x", &[], 1)], vec![c("a", &[], 3), c("b", &[], 2)], vec![c("b", &[], 2), c("d", &[], 4), c("x", &[], 1)], 10);
        assert_eq!(hashes(&v), ["x", "d", "a", "b"]);
        assert!(!more);
        let (v, more) = merge_results(Vec::new(), vec![c("a", &[], 3), c("b", &[], 2)], Vec::new(), 1);
        assert_eq!(hashes(&v), ["a"]);
        assert!(more);
        assert!(is_hash_prefix("abc1") && !is_hash_prefix("abc") && !is_hash_prefix("main"));
    }

    #[test]
    fn compare_args() {
        let f = git::FileChange { path: "b.txt".into(), orig: Some("a.txt".into()), kind: git::Kind::Renamed, group: git::Group::Staged, xy: "R100".into() };
        assert_eq!(compare_diff_args("-U3", "main", Some("dev"), &f).join(" "), "--literal-pathspecs diff --no-color --no-ext-diff -M -U3 main dev -- a.txt b.txt");
        assert_eq!(compare_diff_args("-U3", "v1", None, &f)[6..].join(" "), "v1 -- a.txt b.txt");
    }

    /// Search, compare and set-upstream against a real repository.
    #[test]
    fn git_search_compare_upstream() {
        let p = std::env::temp_dir().join(format!("devdeck-history-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        let g = |a: &[&str]| git::exec(&p, a).unwrap();
        g(&["init", "-q", "-b", "main"]);
        for (k, v) in [("user.name", "Alice"), ("user.email", "alice@example.com"), ("core.autocrlf", "false"), ("commit.gpgsign", "false")] {
            g(&["config", k, v]);
        }
        std::fs::write(p.join("a.txt"), "1\n").unwrap();
        g(&["add", "."]);
        g(&["commit", "-q", "-m", "Initial Commit"]);
        std::fs::write(p.join("a.txt"), "2\n").unwrap();
        g(&["commit", "-q", "-am", "fix the parser", "--author", "Bob <bob@example.com>"]);
        std::fs::write(p.join("b.txt"), "b\n").unwrap();
        g(&["add", "."]);
        g(&["commit", "-q", "-m", "add b"]);
        let refs = vec!["HEAD".to_string()];
        let subjects = |q: &str| search_log(&p, &refs, q, 100).0.iter().map(|c| c.subject().to_string()).collect::<Vec<_>>();
        assert_eq!(subjects("PARSER"), ["fix the parser"]);
        assert_eq!(subjects("bob"), ["fix the parser"]);
        assert_eq!(subjects("alice").len(), 2);
        assert!(subjects("nothing-like-this").is_empty());
        // why it takes two queries: git ANDs --grep with --author
        let both: Vec<String> = ["--grep=parser", "--author=alice", "HEAD"].iter().map(|s| s.to_string()).collect();
        assert!(git::log(&p, &both, 0, 10).0.is_empty());
        let first = git::exec(&p, &["rev-list", "--max-parents=0", "HEAD"]).unwrap().trim().to_string();
        assert_eq!(subjects(&first[..7]), ["Initial Commit"]);

        // compare a ref with HEAD, with the working tree, and from the merge base
        let names = |v: Vec<git::FileChange>| v.into_iter().map(|f| format!("{}{}", f.letter(), f.path)).collect::<Vec<_>>();
        assert_eq!(names(compare_files(&p, &first, Some("HEAD"), false).unwrap().0), ["Ma.txt", "Ab.txt"]);
        std::fs::write(p.join("b.txt"), "changed\n").unwrap();
        assert_eq!(names(compare_files(&p, "HEAD", None, false).unwrap().0), ["Mb.txt"]);
        g(&["branch", "side", &first]);
        let (files, mb) = compare_files(&p, "side", Some("HEAD"), true).unwrap();
        assert_eq!(mb, first);
        assert_eq!(files.len(), 2);

        // set-upstream-to takes the full name of a remote branch that a local branch shadows
        // (a local branch named "origin/x" would win over the short name)
        g(&["update-ref", "refs/remotes/origin/x", "HEAD"]);
        g(&["branch", "origin/x", &first]);
        g(&["config", "remote.origin.url", "https://example.com/r.git"]);
        g(&["config", "remote.origin.fetch", "+refs/heads/*:refs/remotes/origin/*"]);
        g(&["branch", "--set-upstream-to=refs/remotes/origin/x", "side"]);
        assert_eq!(g(&["config", "branch.side.remote"]).trim(), "origin");
        assert_eq!(g(&["config", "branch.side.merge"]).trim(), "refs/heads/x");
        let _ = std::fs::remove_dir_all(&p);
    }
}
