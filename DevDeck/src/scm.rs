//! Source Control extras modeled on VS Code's Git extension: commit message history (Up / Down
//! in the commit box), the commit message length hint (`git.inputValidation`), auto fetch
//! (`git.autofetch`), the commit variants (signed off, no verify, empty), branch protection
//! (`git.branchProtection`), untracked changes in their own group (`git.untrackedChanges`),
//! the rebase message prefill and the names of the conflict kinds.

use std::path::{Path, PathBuf};

use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetFocus;
use windows_sys::Win32::UI::WindowsAndMessaging::{IsIconic, KillTimer, SendMessageW, SetTimer};

use crate::app::{App, Cmd};
use crate::git::{self, FileChange, Group, Kind, Status};
use crate::win;

/// Timer of auto fetch (an id no other timer uses).
pub const TIMER_AUTOFETCH: usize = 41;
/// VS Code's `git.autofetchPeriod` default (seconds).
const AUTOFETCH_SECS: u32 = 180;
/// Messages kept per repository, like VS Code's SCM input history.
const HISTORY_MAX: usize = 50;
/// VS Code's `git.inputValidationSubjectLength` and `git.inputValidationLength`.
const SUBJECT_MAX: usize = 50;
const LINE_MAX: usize = 72;

/// Branches the branch protection guards (VS Code's `git.branchProtection`, opt-in here).
const PROTECTED: [&str; 2] = ["main", "master"];

#[derive(Default)]
pub struct Scm {
    /// Commit messages of `history_root`, oldest first, and the one shown (None: the draft).
    history: Vec<String>,
    history_root: Option<PathBuf>,
    pos: Option<usize>,
    /// What was typed before going back in the history, restored after the newest entry.
    draft: String,
    /// The commit message length warning shown under the commit box.
    pub hint: Option<String>,
    fetch_timer: bool,
    /// Auto fetch stopped for this session after git failed to authenticate, like VS Code's
    /// AutoFetcher: a credential prompt every three minutes would be worse than no fetch.
    fetch_auth_failed: bool,
}

/// Options of a commit beyond amend / all (VS Code's `CommitOptions`).
#[derive(Clone, Copy, Default)]
pub struct CommitX {
    pub signoff: bool,
    pub no_verify: bool,
    pub empty: bool,
    /// The branch protection question was answered already.
    pub protected_ok: bool,
}

impl CommitX {
    pub fn args(&self) -> Vec<&'static str> {
        let mut a = Vec::new();
        if self.signoff {
            a.push("--signoff");
        }
        if self.no_verify {
            a.push("--no-verify");
        }
        if self.empty {
            a.push("--allow-empty");
        }
        a
    }
}

// ------------------------------------------------------------------ conflicts

/// The letter VS Code shows for each kind of conflict (porcelain v2 `XY`).
pub fn conflict_letter(xy: &str) -> char {
    match xy {
        "DD" | "UD" | "DU" => 'D',
        "AU" | "UA" | "AA" => 'A',
        _ => '!',
    }
}

/// VS Code's name of each kind of conflict.
pub fn conflict_label(xy: &str) -> &'static str {
    match xy {
        "DD" => "Conflict: Both Deleted",
        "AU" => "Conflict: Added By Us",
        "UD" => "Conflict: Deleted By Them",
        "UA" => "Conflict: Added By Them",
        "DU" => "Conflict: Deleted By Us",
        "AA" => "Conflict: Both Added",
        _ => "Conflict: Both Modified",
    }
}

// --------------------------------------------------------------------- rebase

/// The message of the commit a stopped rebase replays: `rebase-merge/message` (merge
/// backend), or `rebase-apply/final-commit` / `msg` (apply backend).
pub fn rebase_msg(git_dir: &Path) -> Option<String> {
    ["rebase-merge/message", "rebase-apply/final-commit", "rebase-apply/msg"].iter().find_map(|f| {
        let t = std::fs::read_to_string(git_dir.join(f)).ok()?;
        let m = t.lines().filter(|l| !l.starts_with('#')).collect::<Vec<_>>().join("\n").trim().to_string();
        (!m.is_empty()).then_some(m)
    })
}

// ------------------------------------------------------------------ untracked

/// Moves untracked files out of Changes into their own group, or back.
pub fn regroup_untracked(s: &mut Status, separate: bool) {
    for f in s.files.iter_mut().filter(|f| f.kind == Kind::Untracked) {
        f.group = if separate { Group::Untracked } else { Group::Changes };
    }
}

// --------------------------------------------------------- message validation

/// VS Code's commit input validation: "N characters over 50 in current line" when the line with
/// the caret (`caret` in UTF-16 units, as the edit control counts) is too long. The subject (the
/// first line) may have 50 characters, the other lines 72.
pub fn length_hint(text: &str, caret: usize) -> Option<String> {
    let mut start = 0;
    for (i, line) in text.split('\n').enumerate() {
        let line = line.strip_suffix('\r').unwrap_or(line);
        let len = line.encode_utf16().count();
        if caret <= start + len {
            let max = if i == 0 { SUBJECT_MAX } else { LINE_MAX };
            return (len > max).then(|| format!("{} characters over {max} in current line", len - max));
        }
        // the line, its "\r\n"
        start += len + 2;
    }
    None
}

// -------------------------------------------------------------------- history

/// Steps back (`down` false) or forward in `history` (oldest first) from `pos` (None: the draft
/// is shown). Returns the new position and the text to show; going back from the draft saves it.
pub fn history_step(history: &[String], pos: Option<usize>, down: bool) -> Option<Option<usize>> {
    match (pos, down) {
        (None, false) if !history.is_empty() => Some(Some(history.len() - 1)),
        (Some(p), false) if p > 0 => Some(Some(p - 1)),
        (Some(p), true) if p + 1 < history.len() => Some(Some(p + 1)),
        (Some(_), true) => Some(None),
        _ => None,
    }
}

/// Adds `msg` as the newest entry (an older copy of it goes), keeping the last `HISTORY_MAX`.
pub fn history_push(history: &mut Vec<String>, msg: &str) {
    history.retain(|m| m != msg);
    history.push(msg.to_string());
    if history.len() > HISTORY_MAX {
        history.drain(..history.len() - HISTORY_MAX);
    }
}

/// One message per line: backslashes and line breaks escaped.
fn escape(m: &str) -> String {
    m.replace('\\', "\\\\").replace('\r', "").replace('\n', "\\n")
}

fn unescape(l: &str) -> String {
    let mut out = String::new();
    let mut it = l.chars();
    while let Some(c) = it.next() {
        if c == '\\' {
            match it.next() {
                Some('n') => out.push('\n'),
                Some(o) => out.push(o),
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// The history file: the repository first, then one message per line, oldest first.
pub fn format_history(root: &str, history: &[String]) -> String {
    let mut t = root.to_string();
    for m in history {
        t.push('\n');
        t.push_str(&escape(m));
    }
    t.push('\n');
    t
}

pub fn parse_history(root: &str, text: &str) -> Vec<String> {
    let mut lines = text.lines();
    if !lines.next().is_some_and(|l| l.eq_ignore_ascii_case(root)) {
        return Vec::new();
    }
    let mut v: Vec<String> = lines.filter(|l| !l.is_empty()).map(unescape).collect();
    if v.len() > HISTORY_MAX {
        v.drain(..v.len() - HISTORY_MAX);
    }
    v
}

/// %APPDATA%\DevDeck\commits\<hash of the repository>.txt
fn history_path(root: &str) -> PathBuf {
    // FNV-1a: stable across builds, unlike std's hasher
    let mut h: u64 = 0xcbf29ce484222325;
    for b in root.to_lowercase().bytes() {
        h = (h ^ b as u64).wrapping_mul(0x100000001b3);
    }
    let base = PathBuf::from(std::env::var("APPDATA").unwrap_or_else(|_| ".".into()));
    base.join("DevDeck").join("commits").join(format!("{h:016x}.txt"))
}

fn read_history(root: &str) -> Vec<String> {
    std::fs::read_to_string(history_path(root)).map(|t| parse_history(root, &t)).unwrap_or_default()
}

// ------------------------------------------------------------------------ app

impl App {
    /// Loads the commit message history of the open repository (once).
    fn history_load(&mut self) -> Option<String> {
        let root = self.root()?;
        if self.scm.history_root.as_ref() != Some(&root) {
            self.scm.history = read_history(&root.display().to_string());
            self.scm.history_root = Some(root.clone());
            self.scm.pos = None;
        }
        Some(root.display().to_string())
    }

    /// Up at the start of the commit box / Down at its end: the previous / next commit message,
    /// like VS Code's SCM input history (`scm.viewPreviousCommit` / `scm.viewNextCommit`).
    /// Up anywhere else on the first line first goes to its start, Down on the last line to its
    /// end, as in VS Code's editor. Returns false to let the edit control move the caret.
    pub fn commit_history_key(&mut self, down: bool) -> bool {
        let h = self.commit_edit;
        let text = win::get_text(h);
        let len = text.encode_utf16().count();
        let (mut a, mut b) = (0u32, 0u32);
        let (line, lines) = unsafe {
            SendMessageW(h, 0x00B0 /* EM_GETSEL */, &mut a as *mut u32 as usize, &mut b as *mut u32 as isize);
            (SendMessageW(h, 0x00C9 /* EM_LINEFROMCHAR */, b as usize, 0), SendMessageW(h, 0x00BA /* EM_GETLINECOUNT */, 0, 0))
        };
        if a != b || (!down && line != 0) || (down && line + 1 < lines) {
            return false;
        }
        let edge = if down { len } else { 0 };
        if b as usize != edge {
            unsafe {
                SendMessageW(h, 0x00B1 /* EM_SETSEL */, edge, edge as isize);
            }
            return true;
        }
        if self.history_load().is_none() {
            return false;
        }
        let Some(pos) = history_step(&self.scm.history, self.scm.pos, down) else { return true };
        if self.scm.pos.is_none() {
            self.scm.draft = text.replace("\r\n", "\n");
        }
        self.scm.pos = pos;
        let show = match pos {
            Some(p) => self.scm.history[p].clone(),
            None => std::mem::take(&mut self.scm.draft),
        };
        win::set_text(h, &show);
        // VS Code puts the caret at the start of an older message and at the end of a newer one,
        // so holding the key keeps going
        let at = if down { show.replace('\n', "\r\n").encode_utf16().count() } else { 0 };
        unsafe {
            SendMessageW(h, 0x00B1 /* EM_SETSEL */, at, at as isize);
        }
        self.edit_changed();
        true
    }

    /// Remembers a committed message (newest last) and goes back to an empty draft.
    pub fn commit_history_add(&mut self, msg: &str) {
        self.scm.pos = None;
        self.scm.draft.clear();
        let msg = msg.trim();
        let Some(root) = self.history_load() else { return };
        if msg.is_empty() {
            return;
        }
        // entries other windows of the repository added since are kept
        let mut list = read_history(&root);
        history_push(&mut list, msg);
        let path = history_path(&root);
        if let Some(d) = path.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        let _ = std::fs::write(path, format_history(&root, &list));
        self.scm.history = list;
    }

    /// Recomputes the commit message length hint (while the commit box has the keyboard and
    /// `git.inputValidation` is on).
    pub fn commit_validate(&mut self) {
        let h = self.commit_edit;
        let hint = if self.st.commit_validation && unsafe { GetFocus() } == h && !h.is_null() {
            let mut b = 0u32;
            unsafe {
                SendMessageW(h, 0x00B0 /* EM_GETSEL */, 0, &mut b as *mut u32 as isize);
            }
            length_hint(&win::get_text(h), b as usize)
        } else {
            None
        };
        if hint == self.scm.hint {
            return;
        }
        let relayout = hint.is_some() != self.scm.hint.is_some();
        self.scm.hint = hint;
        if relayout {
            self.layout();
        } else {
            self.invalidate();
        }
    }

    // ------------------------------------------------------------- auto fetch

    /// Runs the auto fetch timer while it is on and a repository with remotes is open, and
    /// only then: between ticks nothing runs.
    pub fn autofetch_sync(&mut self) {
        let want = self.st.autofetch && !self.scm.fetch_auth_failed && self.status().is_some_and(|s| !s.remotes.is_empty());
        if want != self.scm.fetch_timer {
            self.scm.fetch_timer = want;
            unsafe {
                if want {
                    SetTimer(self.hwnd, TIMER_AUTOFETCH, AUTOFETCH_SECS * 1000, None);
                } else {
                    KillTimer(self.hwnd, TIMER_AUTOFETCH);
                }
            }
        }
    }

    /// A quiet `git fetch`: a failure (offline, no credentials) is only in the Output log.
    pub fn autofetch_tick(&mut self) {
        self.autofetch_sync();
        // skipped while minimized or while another git operation runs
        if !self.scm.fetch_timer || unsafe { IsIconic(self.hwnd) } != 0 || !self.ops.is_empty() {
            return;
        }
        self.autofetch_run();
    }

    fn autofetch_run(&mut self) {
        let on_err: crate::app::OnErr = Box::new(|app, e| {
            let s = e.stderr.to_lowercase();
            if s.contains("authentication failed") || s.contains("could not read username") || s.contains("permission denied") {
                app.scm.fetch_auth_failed = true;
                app.autofetch_sync();
            }
            true
        });
        self.op("Fetching", |root| git::exec(root, &["fetch"]), None, Some(on_err));
    }

    // ----------------------------------------------------------------- groups

    pub fn stage_all_untracked(&mut self) {
        let files = self.group_files(Group::Untracked);
        self.stage(files);
    }

    pub fn discard_all_untracked(&mut self) {
        let files = self.group_files(Group::Untracked);
        self.discard(files);
    }

    fn group_files(&self, g: Group) -> Vec<FileChange> {
        self.status().map(|s| s.files.iter().filter(|f| f.group == g).cloned().collect()).unwrap_or_default()
    }

    // ----------------------------------------------------------------- commit

    /// The protected branch a commit would go to, if branch protection is on.
    pub fn protected_branch(&self) -> Option<String> {
        let b = self.status()?.branch.clone()?;
        (self.st.branch_protection && PROTECTED.contains(&b.as_str())).then_some(b)
    }

    /// Asks before committing to a protected branch (VS Code's `git.branchProtectionPrompt`
    /// "alwaysPrompt"): commit to a new branch, or commit anyway.
    pub fn confirm_protected(&mut self, amend: bool, all: bool, post_cmd: u8, x: CommitX) {
        let x = CommitX { protected_ok: true, ..x };
        self.confirm("You are trying to commit to a protected branch and you might not have permission to push your commits to the remote.\n\nHow would you like to proceed?", "", &["Commit to a New Branch", "Commit Anyway"], move |app, i| {
            if i == 1 {
                app.commit_opts(amend, all, post_cmd, x);
                return;
            }
            app.input("Please provide a new branch name", "", move |app, name| {
                let name = crate::app::sanitize_branch(name.trim());
                if name.is_empty() {
                    return;
                }
                // the commit runs once the new branch is checked out, never on the protected one
                let then: crate::app::Then = Box::new(move |app| app.commit_opts(amend, all, post_cmd, x));
                app.op("Create Branch", move |root| git::exec(root, &["checkout", "-q", "-b", &name]), Some(then), None);
            });
        });
    }

    /// Commands of this module, run before the others; false when `c` isn't one of them.
    pub fn scm_exec(&mut self, c: Cmd) -> bool {
        let toggle = |app: &mut App, on: bool, what: &str| {
            app.st.save();
            app.info(format!("{what} {}.", if on { "enabled" } else { "disabled" }));
        };
        match c {
            Cmd::ToggleAutofetch => {
                self.st.autofetch = !self.st.autofetch;
                self.scm.fetch_auth_failed = false;
                self.autofetch_sync();
                // like VS Code, turning it on fetches right away
                if self.st.autofetch && self.scm.fetch_timer && self.ops.is_empty() {
                    self.autofetch_run();
                }
                toggle(self, self.st.autofetch, "Auto fetch (every 3 minutes)");
            }
            Cmd::ToggleInputValidation => {
                self.st.commit_validation = !self.st.commit_validation;
                self.commit_validate();
                toggle(self, self.st.commit_validation, "Commit message validation");
            }
            Cmd::ToggleUntrackedSeparate => {
                self.st.untracked_separate = !self.st.untracked_separate;
                let sep = self.st.untracked_separate;
                if let Some(r) = self.repo.as_mut() {
                    regroup_untracked(&mut r.status, sep);
                }
                self.rebuild_changes();
                self.clamp_scroll(crate::app::Area::Changes);
                toggle(self, sep, "Untracked changes in a separate group");
            }
            Cmd::ToggleBranchProtection => {
                self.st.branch_protection = !self.st.branch_protection;
                toggle(self, self.st.branch_protection, "Branch protection (main, master)");
            }
            Cmd::StageAllUntracked | Cmd::DiscardAllUntracked | Cmd::CommitSignedOff | Cmd::CommitAllSignedOff | Cmd::CommitNoVerify | Cmd::CommitEmpty if self.repo.is_none() => {
                self.info("There are no available repositories. Open a folder first.");
            }
            Cmd::StageAllUntracked => self.stage_all_untracked(),
            Cmd::DiscardAllUntracked => self.discard_all_untracked(),
            Cmd::CommitSignedOff => self.commit_opts(false, false, 0, CommitX { signoff: true, ..Default::default() }),
            Cmd::CommitAllSignedOff => self.commit_opts(false, true, 0, CommitX { signoff: true, ..Default::default() }),
            Cmd::CommitNoVerify => {
                self.confirm("You are about to commit your changes without verification, this skips pre-commit hooks and can be undesirable.\n\nAre you sure to continue?", "", &["OK"], |app, _| {
                    app.commit_opts(false, false, 0, CommitX { no_verify: true, ..Default::default() });
                });
            }
            Cmd::CommitEmpty => {
                self.confirm("Are you sure you want to create an empty commit?", "", &["Yes"], |app, _| {
                    app.commit_opts(false, false, 0, CommitX { empty: true, ..Default::default() });
                });
            }
            _ => return false,
        }
        self.invalidate();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conflict_names() {
        assert_eq!((conflict_letter("UU"), conflict_label("UU")), ('!', "Conflict: Both Modified"));
        assert_eq!((conflict_letter("DU"), conflict_label("DU")), ('D', "Conflict: Deleted By Us"));
        assert_eq!((conflict_letter("UA"), conflict_label("UA")), ('A', "Conflict: Added By Them"));
        assert_eq!((conflict_letter("DD"), conflict_label("DD")), ('D', "Conflict: Both Deleted"));
        assert_eq!((conflict_letter("AA"), conflict_label("AA")), ('A', "Conflict: Both Added"));
    }

    #[test]
    fn length_hint_checks_the_caret_line() {
        let subject = "a".repeat(55);
        assert_eq!(length_hint(&subject, 3).as_deref(), Some("5 characters over 50 in current line"));
        assert_eq!(length_hint(&"a".repeat(50), 50), None);
        // the body allows 72; the caret's line is the one checked
        let text = format!("{subject}\r\n\r\n{}", "b".repeat(80));
        let body = 55 + 2 + 2 + 1;
        assert_eq!(length_hint(&text, body).as_deref(), Some("8 characters over 72 in current line"));
        assert_eq!(length_hint(&text, 57), None);
        // UTF-16 units, as VS Code counts
        assert_eq!(length_hint(&"\u{1F600}".repeat(26), 0).as_deref(), Some("2 characters over 50 in current line"));
    }

    #[test]
    fn history_navigation() {
        let h: Vec<String> = vec!["one".into(), "two".into()];
        // Up from the draft shows the newest, then older ones, and stops at the oldest
        assert_eq!(history_step(&h, None, false), Some(Some(1)));
        assert_eq!(history_step(&h, Some(1), false), Some(Some(0)));
        assert_eq!(history_step(&h, Some(0), false), None);
        // Down goes forward and past the newest back to the draft
        assert_eq!(history_step(&h, Some(0), true), Some(Some(1)));
        assert_eq!(history_step(&h, Some(1), true), Some(None));
        assert_eq!(history_step(&h, None, true), None);
        assert_eq!(history_step(&[], None, false), None);
    }

    #[test]
    fn history_push_dedupes_and_caps() {
        let mut h = Vec::new();
        for i in 0..60 {
            history_push(&mut h, &format!("m{i}"));
        }
        assert_eq!(h.len(), HISTORY_MAX);
        assert_eq!(h[0], "m10");
        history_push(&mut h, "m20");
        assert_eq!(h.last().map(String::as_str), Some("m20"));
        assert_eq!(h.iter().filter(|m| *m == "m20").count(), 1);
    }

    #[test]
    fn history_file_round_trip() {
        let h = vec!["fix: a\n\nbody \\n line".to_string(), "two".to_string()];
        let t = format_history("C:\\repo", &h);
        assert_eq!(parse_history("c:\\REPO", &t), h);
        assert!(parse_history("C:\\other", &t).is_empty());
    }

    #[test]
    fn untracked_regroup() {
        let mut s = Status::default();
        s.files.push(FileChange { path: "n".into(), orig: None, kind: Kind::Untracked, group: Group::Changes, xy: "??".into() });
        s.files.push(FileChange { path: "m".into(), orig: None, kind: Kind::Modified, group: Group::Changes, xy: ".M".into() });
        regroup_untracked(&mut s, true);
        assert_eq!((s.files[0].group, s.files[1].group), (Group::Untracked, Group::Changes));
        regroup_untracked(&mut s, false);
        assert_eq!(s.files[0].group, Group::Changes);
    }

    #[test]
    fn commit_args() {
        let x = CommitX { signoff: true, empty: true, ..Default::default() };
        assert_eq!(x.args(), vec!["--signoff", "--allow-empty"]);
    }

    #[test]
    fn rebase_message() {
        let d = std::env::temp_dir().join(format!("devdeck-scm-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("rebase-merge")).unwrap();
        assert_eq!(rebase_msg(&d), None);
        std::fs::write(d.join("rebase-merge/message"), "feat: x\n\nbody\n# comment\n").unwrap();
        assert_eq!(rebase_msg(&d).as_deref(), Some("feat: x\n\nbody"));
        let _ = std::fs::remove_dir_all(&d);
    }
}
