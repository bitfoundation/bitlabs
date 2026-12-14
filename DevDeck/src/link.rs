//! Links in text, like VS Code: URLs and file paths (with an optional `:line:col` or
//! `(line,col)` suffix) in the terminal, the editor, diffs and the Output panel. Hovering one
//! with Ctrl held underlines it, and Ctrl+click opens it: a URL in the browser, a file of the
//! open folder in an editor tab (at its line), a folder in the Explorer view, anything else
//! with its default app.

use std::path::{Path, PathBuf};

use windows_sys::Win32::UI::Input::KeyboardAndMouse::VK_CONTROL;
use windows_sys::Win32::UI::WindowsAndMessaging::{GetClientRect, LoadCursorW, SetCursor, WindowFromPoint, IDC_ARROW};

fn client_to_screen(hwnd: windows_sys::Win32::Foundation::HWND, x: i32, y: i32) -> windows_sys::Win32::Foundation::POINT {
    let mut p = windows_sys::Win32::Foundation::POINT { x, y };
    unsafe { windows_sys::Win32::Graphics::Gdi::ClientToScreen(hwnd, &mut p) };
    p
}

use crate::app::*;
use crate::win::{self, contains};

/// Where the hovered link is painted: from char `s` of `line` to char `e` of `end`, which is
/// `line` but in a terminal, where a link the terminal wrapped goes on in the next lines.
#[derive(Clone, Copy, PartialEq)]
pub struct Link {
    pub at: At,
    pub line: usize,
    pub s: usize,
    pub end: usize,
    pub e: usize,
}

#[derive(Clone, Copy, PartialEq)]
pub enum At {
    /// A terminal, by id.
    Term(u64),
    Editor,
    /// A diff side (0 left / inline, 1 right).
    Diff(u8),
    Output,
}

pub enum Target {
    Url(String),
    Path(PathBuf, Option<(usize, Option<usize>)>),
}

const SCHEMES: [&str; 6] = ["https://", "http://", "ftp://", "file://", "mailto:", "www."];

/// Files outside the open folder that open with their default app: documents, images and
/// media. Anything else is only selected in File Explorer, since its default app may run it
/// (a deny list of programs and scripts can't be complete: `.sh` runs in Git Bash, `.py` in
/// Python...).
const DOCUMENTS: &str = " txt log md markdown csv tsv json xml yaml yml toml ini pdf htm html png jpg jpeg gif bmp webp tif tiff ico svg mp3 wav ogg flac m4a mp4 mkv avi mov webm ";

/// The link candidate around char `col` of `line`: its char range and whether it's a URL (a
/// path only counts when it exists, see `target`).
pub fn find(line: &[char], col: usize) -> Option<(usize, usize, bool)> {
    // a URL keeps its query and fragment (`?code=1&x=*`, like VS Code); a Windows path can't
    // have `?` or `*`, so they end a path
    let ok = |c: char, url: bool| c == '\0' || !(c.is_whitespace() || c.is_control() || "\"'<>`|".contains(c) || (!url && "*?".contains(c)));
    let token = |url: bool| {
        if !ok(*line.get(col)?, url) {
            return None;
        }
        let (mut s, mut e) = (col, col + 1);
        while s > 0 && ok(line[s - 1], url) {
            s -= 1;
        }
        while e < line.len() && ok(line[e], url) {
            e += 1;
        }
        Some((s, e))
    };
    let (us, ue) = token(true)?;
    // a URL starts at its scheme, so "(https://x)" and "url=https://x" link the URL only
    let starts = |i: usize, p: &str| p.chars().enumerate().all(|(k, c)| line.get(i + k).is_some_and(|x| x.to_ascii_lowercase() == c));
    let url = (us..=col).rev().find(|&i| (i == us || !line[i - 1].is_ascii_alphanumeric()) && SCHEMES.iter().any(|p| starts(i, p)));
    let (s, mut e) = match url {
        Some(u) => (u, ue),
        None => {
            let (mut s, e) = token(false)?;
            while s < e && "([{".contains(line[s]) {
                s += 1;
            }
            (s, e)
        }
    };
    // trailing punctuation and unbalanced closing brackets aren't part of it
    while e > s {
        let c = line[e - 1];
        let open = match c {
            ')' => '(',
            ']' => '[',
            '}' => '{',
            _ => ' ',
        };
        let count = |ch: char| line[s..e].iter().filter(|&&x| x == ch).count();
        if !(".,;:!?".contains(c) || (open != ' ' && count(open) < count(c))) {
            break;
        }
        e -= 1;
    }
    let path_like = || line[s..e].iter().any(|c| matches!(c, '/' | '\\' | '.')) && line[s..e].iter().any(|c| c.is_alphanumeric());
    (col >= s && col < e && (url.is_some() || path_like())).then_some((s, e, url.is_some()))
}

/// Splits a `(line)` / `(line,col)` suffix (MSBuild) or a `:line[:col]` one off a path.
fn split_pos(t: &str) -> (&str, Option<(usize, Option<usize>)>) {
    if let Some((p, inner)) = t.strip_suffix(')').and_then(|x| x.rsplit_once('(')) {
        let mut n = inner.split(',').map(|v| v.trim().parse::<usize>().ok());
        if let (Some(Some(l)), c, None) = (n.next(), n.next(), n.next()) {
            if c.is_none() || c.is_some_and(|c| c.is_some()) {
                return (p, Some((l, c.flatten())));
            }
        }
    }
    crate::quickopen::split_line(t)
}

/// What link text `t` opens: a URL, or an existing file or folder (relative paths are looked
/// up in `bases`, also without the `a/` / `b/` prefix of git's diff output).
pub fn target(t: &str, url: bool, bases: &[PathBuf]) -> Option<Target> {
    let low = t.to_ascii_lowercase();
    if low.starts_with("file://") {
        // file:///C:/x and file://server/share
        return target(&crate::cli::file_url_path(t)?, false, bases);
    }
    if url {
        return Some(Target::Url(if low.starts_with("www.") { format!("https://{t}") } else { t.to_string() }));
    }
    let (p, pos) = split_pos(t);
    if remote(Path::new(p)) {
        return None;
    }
    let p = Path::new(p);
    let mut cands: Vec<PathBuf> = if p.is_absolute() { vec![p.to_path_buf()] } else { bases.iter().map(|b| b.join(p)).collect() };
    if let Ok(q) = p.strip_prefix("a").or_else(|_| p.strip_prefix("b")) {
        cands.extend(bases.iter().map(|b| b.join(q)));
    }
    // (each candidate is checked too: a base joined with the text must not become one either)
    cands.into_iter().find(|c| !remote(c) && c.exists()).map(|c| Target::Path(c, pos))
}

/// Whether looking up path `p` could leave this machine or open a device, so it never is: that
/// happens on hover, on the UI thread, where an unreachable host blocks for many seconds, and
/// any host the text names would get this user's credentials (NTLM). Windows reads any two
/// separators at the start as a UNC path (`\\host`, `//host`, `\/host`, `/\host`), `\??\` as
/// an NT path, and `\\?\` / `\\.\` as verbatim and device paths (`\\?\UNC\host`, `\\.\pipe`),
/// which a link never needs: only a drive path (`C:\x`) or one without a prefix is looked up.
fn remote(p: &Path) -> bool {
    use std::path::{Component, Prefix};
    let s = p.as_os_str().to_string_lossy();
    let sep = |c: char| c == '\\' || c == '/';
    let mut c = s.chars();
    let (a, b) = (c.next(), c.next());
    if a.is_some_and(sep) && (b.is_some_and(sep) || (b == Some('?') && c.next() == Some('?') && c.next().is_some_and(sep))) {
        return true;
    }
    matches!(p.components().next(), Some(Component::Prefix(x)) if !matches!(x.kind(), Prefix::Disk(_)))
}

/// The link in `chars[s..e]` (as `find` found it) and what it opens, with the end of the part
/// that links, which is `e` but for `grep -n` / `git grep -n` / `rg` output (`src/a.rs:55:fn x`,
/// a match at column 1 runs into the line number): when the whole text isn't a file, the
/// longest `path:line[:col]` before a colon is tried, if the pointer (`col`) is on it. `marks`
/// are the combining marks of each char, if any (a terminal's).
fn resolve(chars: &[char], marks: &[&str], s: usize, e: usize, url: bool, col: usize, bases: &[PathBuf]) -> Option<(usize, Target)> {
    let text = |e: usize| -> String {
        let mut t = String::new();
        for (i, &c) in chars.iter().enumerate().take(e).skip(s) {
            if c != '\0' {
                t.push(c);
            }
            t.push_str(marks.get(i).copied().unwrap_or(""));
        }
        t
    };
    if let Some(t) = target(&text(e), url, bases) {
        return Some((e, t));
    }
    if url {
        return None;
    }
    (col + 1..e).rev().filter(|&k| chars[k] == ':').find_map(|k| {
        let t = text(k);
        split_pos(&t).1?;
        Some((k, target(&t, false, bases)?))
    })
}

impl App {
    /// The link at client point `x`, `y` (on `hit`), and what it opens.
    pub fn link_at(&self, hit: Hit, x: i32, y: i32) -> Option<(Link, Target)> {
        let folder = self.folder();
        let mw = self.fonts.mono_w;
        // a terminal's chars are those of the lines it wrapped into one, each with its marks
        // and its (line, col)
        #[allow(clippy::type_complexity)]
        let mut term: Option<(Vec<&str>, Vec<(usize, usize)>)> = None;
        let (at, line, chars, col, mut bases): (At, usize, Vec<char>, usize, Vec<PathBuf>) = match hit {
            h @ (Hit::TermBody | Hit::EditorTerm) => {
                let ed = h == Hit::EditorTerm;
                let t = self.terms.get(if ed { self.editor_term()? } else { self.panel_term()? })?;
                let (r, (cw, ch), sc) = (self.term_rect_of(ed), self.term_cell(), &t.screen);
                let row = ((y - r.top) / ch.max(1)) as usize;
                if x < r.left || y < r.top || row >= sc.rows {
                    return None;
                }
                let li = sc.total_lines() - sc.rows - t.scroll.min(sc.scrollback.len()) + row;
                let (cells, pos, col) = wrapped_cells(sc, li, ((x - r.left) / cw.max(1)) as usize)?;
                // relative paths are looked up from the shell's current folder first, as it
                // reports it, then from the folder the terminal started in
                let bases: Vec<PathBuf> = sc.cwd.iter().chain(t.cwd.iter()).cloned().chain(folder.clone()).collect();
                if let Some(l) = hyperlink(sc, &cells, &pos, col, t.id, &bases) {
                    return Some(l);
                }
                term = Some((cells.iter().map(|c| sc.mark(c)).collect(), pos));
                (At::Term(t.id), li, cells.iter().map(|c| c.ch).collect(), col, bases)
            }
            Hit::EditorText => {
                let MainView::File(f) = &self.view else { return None };
                // half a char to the left: the char under the pointer, not the nearest edge
                let (l, c) = self.editor_pos_at(x - mw / 2, y)?;
                let dir = folder.as_ref().and_then(|r| r.join(&f.path).parent().map(Path::to_path_buf));
                (At::Editor, l, f.lines[l].chars().collect(), c, dir.into_iter().collect())
            }
            Hit::DiffRow(_) => {
                let MainView::Diff(d) = &self.view else { return None };
                let (side, (row, c)) = self.diff_pos_at(x - mw / 2, y, None)?;
                (At::Diff(side), row, d.side_line(row, side)?.text.trim_end_matches('\r').chars().collect(), c, Vec::new())
            }
            _ if self.st.output_visible && !self.st.panel_terminal && contains(&self.l.output_body, x, y) => {
                let b = self.l.output_body;
                let li = ((y - b.top + self.scroll[Area::Output as usize]) / self.fonts.mono_small_h.max(1)) as usize;
                let x0 = b.left + self.s(20);
                if x < x0 {
                    return None;
                }
                (At::Output, li, crate::git::log_lines(li, 1).pop()?.chars().collect(), ((x - x0) / self.fonts.mono_small_w.max(1)) as usize, Vec::new())
            }
            _ => return None,
        };
        bases.extend(folder);
        let (s, e, url) = find(&chars, col)?;
        let marks = term.as_ref().map_or(&[][..], |t| &t.0[..]);
        let (e, target) = resolve(&chars, marks, s, e, url, col, &bases)?;
        let link = match &term {
            Some((_, pos)) => Link { at, line: pos[s].0, s: pos[s].1, end: pos[e - 1].0, e: pos[e - 1].1 + 1 },
            None => Link { at, line, s, end: line, e },
        };
        Some((link, target))
    }

    /// Mouse move (after `set_hover`), or Ctrl pressed / released: underlines the link under
    /// the pointer while Ctrl is held, and shows the hand pointer over it.
    pub fn hover_link(&mut self, x: i32, y: i32) {
        let l = if crate::key_down(VK_CONTROL) && self.drag.is_none() && self.overlay.is_none() { self.link_at(self.hover, x, y).map(|l| l.0) } else { None };
        if l != self.link {
            self.link = l;
            self.invalidate();
            // set the pointer here: a WM_SETCURSOR sent now would find the app busy (this runs
            // inside it) and get the default arrow
            let mut rc = windows_sys::Win32::Foundation::RECT { left: 0, top: 0, right: 0, bottom: 0 };
            unsafe {
                GetClientRect(self.hwnd, &mut rc);
                if contains(&rc, x, y) && WindowFromPoint(client_to_screen(self.hwnd, x, y)) == self.hwnd {
                    SetCursor(LoadCursorW(std::ptr::null_mut(), self.cursor_for(x, y).unwrap_or(IDC_ARROW)));
                }
            }
        }
    }

    /// Ctrl pressed or released: the link under the pointer, without a mouse move.
    pub fn ctrl_changed(&mut self) {
        let mut p = windows_sys::Win32::Foundation::POINT { x: 0, y: 0 };
        unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut p);
            windows_sys::Win32::Graphics::Gdi::ScreenToClient(self.hwnd, &mut p);
        }
        // the link is in the editor group under the pointer
        let k = if self.drag.is_none() && self.overlay.is_none() { self.group_at(p.x, p.y).unwrap_or(self.grp.active) } else { self.grp.active };
        self.with_group(k, |a| a.hover_link(p.x, p.y));
    }

    /// Ctrl+click: opens the link under the pointer, if there is one.
    pub fn follow_link(&mut self, hit: Hit, x: i32, y: i32) -> bool {
        let Some((_, t)) = self.link_at(hit, x, y) else { return false };
        self.link = None;
        match t {
            Target::Url(u) => win::shell_open(&u),
            Target::Path(p, pos) => {
                // the real path: Windows ignores trailing dots and spaces, so `x.bat.` is `x.bat`
                let Some(real) = std::fs::canonicalize(&p).ok().map(crate::cli::simplify) else { return false };
                let rel = self.folder().and_then(|r| Some(real.strip_prefix(crate::cli::simplify(std::fs::canonicalize(r).ok()?)).ok()?.to_string_lossy().replace('\\', "/")));
                match rel {
                    Some(rel) if real.is_file() => self.open_file_at(rel, pos),
                    Some(rel) if !rel.is_empty() => self.reveal_in_explorer(&rel),
                    _ if real.is_dir() => win::shell_open(&real.display().to_string()),
                    // outside the folder: never run anything
                    _ if is_document(&real) => win::shell_open(&real.display().to_string()),
                    _ => win::reveal(&real.display().to_string()),
                }
            }
        }
        self.invalidate();
        true
    }
}

/// Lines a link is looked for in before and after the hovered one, when the terminal wrapped
/// them into one: a URL of a few thousand chars, not a whole wrapped log.
const MAX_WRAPPED: usize = 32;

/// Terminal line `li` joined with the lines the terminal wrapped it from and into (a long URL
/// or path that goes on in the next line), as its cells, each one's (line, col), and the index
/// of column `col` of `li` in them; None when `col` is past the end of `li`.
#[allow(clippy::type_complexity)]
fn wrapped_cells(sc: &crate::term::Screen, li: usize, col: usize) -> Option<(Vec<crate::term::Cell>, Vec<(usize, usize)>, usize)> {
    let mut a = li;
    while a > 0 && li - a < MAX_WRAPPED && sc.wraps(a - 1) {
        a -= 1;
    }
    let mut b = li;
    while b - li < MAX_WRAPPED && sc.wraps(b) {
        b += 1;
    }
    let (mut cells, mut pos, mut at) = (Vec::new(), Vec::new(), None);
    for i in a..=b {
        let Some(l) = sc.line(i) else { break };
        if i == li {
            at = (col < l.len()).then_some(cells.len() + col);
        }
        cells.extend_from_slice(l);
        pos.extend((0..l.len()).map(|c| (i, c)));
    }
    Some((cells, pos, at?))
}

/// The OSC 8 hyperlink on cell `col` of a terminal's `cells` (as `wrapped_cells` joined them,
/// `pos` their (line, col)), over the cells around it that carry the same link, and what it
/// opens. The same rules as for links in text apply: only a web or mail URL opens in the
/// browser, a `file:` URI is a path of this machine checked like any other (never a network
/// one, nor a host's), and another scheme (`javascript:`, an app's protocol) doesn't link.
fn hyperlink(sc: &crate::term::Screen, cells: &[crate::term::Cell], pos: &[(usize, usize)], col: usize, id: u64, bases: &[PathBuf]) -> Option<(Link, Target)> {
    let uri = sc.link(&cells[col])?;
    let low = uri.to_ascii_lowercase();
    let target = if ["http://", "https://", "ftp://", "mailto:"].iter().any(|p| low.starts_with(p)) {
        Target::Url(uri.to_string())
    } else if low.starts_with("file:") {
        let path = crate::term::local_path(&crate::term::file_uri_path(uri.split(['#', '?']).next()?)?)?;
        target(&path, false, bases)?
    } else {
        return None;
    };
    let same = |c: &crate::term::Cell| sc.link(c) == Some(uri);
    let (mut s, mut e) = (col, col + 1);
    while s > 0 && same(&cells[s - 1]) {
        s -= 1;
    }
    while e < cells.len() && same(&cells[e]) {
        e += 1;
    }
    Some((Link { at: At::Term(id), line: pos[s].0, s: pos[s].1, end: pos[e - 1].0, e: pos[e - 1].1 + 1 }, target))
}

/// Whether the file at (real path) `p` is a document, image or media file that is safe to open
/// with its default app.
fn is_document(p: &Path) -> bool {
    p.extension().is_some_and(|e| DOCUMENTS.contains(&format!(" {} ", e.to_string_lossy().to_ascii_lowercase())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_documents_open_outside_the_folder() {
        assert!(is_document(Path::new(r"C:\x\notes.TXT")));
        assert!(is_document(Path::new(r"C:\x\a.pdf")));
        for p in [r"C:\x\a.exe", r"C:\x\a.bat", r"C:\x\a.sh", r"C:\x\a.py", r"C:\x\a.chm", r"C:\x\a", r"C:\x\a.txt.lnk"] {
            assert!(!is_document(Path::new(p)), "{p}");
        }
        // a trailing dot hides the extension in the text, not in the real path
        let d = std::env::temp_dir().join(format!("devdeck-link-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("t.bat"), "rem").unwrap();
        let real = crate::cli::simplify(std::fs::canonicalize(d.join("t.bat.")).unwrap());
        assert_eq!(real.extension().unwrap(), "bat");
        assert!(!is_document(&real));
        let _ = std::fs::remove_dir_all(&d);
        // UNC paths are never looked up
        assert!(target(r"\\192.0.2.1\share\x.txt", false, &[]).is_none());
        assert!(target("file://192.0.2.1/share/x.txt", false, &[]).is_none());
    }

    fn at(s: &str, col: usize) -> Option<String> {
        let c: Vec<char> = s.chars().collect();
        find(&c, col).map(|(s, e, _)| c[s..e].iter().collect())
    }

    #[test]
    fn finds_urls_and_paths() {
        assert_eq!(at("see https://x.dev/a_(b). ok", 6).as_deref(), Some("https://x.dev/a_(b)"));
        assert_eq!(at("(https://x.dev/a)", 3).as_deref(), Some("https://x.dev/a"));
        assert_eq!(at("url=https://x.dev", 6).as_deref(), Some("https://x.dev"));
        // left of the scheme it's only a path candidate, which doesn't exist
        assert!(!find(&"url=https://x.dev".chars().collect::<Vec<_>>(), 1).is_some_and(|l| l.2));
        assert_eq!(at("--> src/app.rs:12:5: error", 6).as_deref(), Some("src/app.rs:12:5"));
        assert_eq!(at("at a.cs(3,4): x", 3).as_deref(), Some("a.cs(3,4)"));
        assert_eq!(at("'C:\\x\\y.txt'", 3).as_deref(), Some("C:\\x\\y.txt"));
        assert_eq!(at("plain words", 2), None);
        assert_eq!(at("a ... b", 3), None);
    }

    #[test]
    fn splits_positions() {
        assert_eq!(split_pos("a.rs:12:5"), ("a.rs", Some((12, Some(5)))));
        assert_eq!(split_pos("a.cs(3,4)"), ("a.cs", Some((3, Some(4)))));
        assert_eq!(split_pos("a.cs(3)"), ("a.cs", Some((3, None))));
        assert_eq!(split_pos("C:\\a.rs"), ("C:\\a.rs", None));
        assert_eq!(split_pos("f(x)"), ("f(x)", None));
    }

    /// Any spelling Windows reads as a UNC, NT, verbatim or device path is never looked up.
    #[test]
    fn network_and_device_paths_never_looked_up() {
        let base = [std::env::temp_dir()];
        for t in [
            r"\\192.0.2.1\share\x.txt",
            "//192.0.2.1/share/x.txt",
            r"\/192.0.2.1/share/x.txt",
            r"/\192.0.2.1\share\x.txt",
            r"\\?\UNC\192.0.2.1\share\x.txt",
            r"\\?\C:\Windows",
            r"\\.\pipe\x",
            r"\\.\C:\Windows",
            r"\??\UNC\192.0.2.1\share\x.txt",
            r"/??/C:/Windows",
            "file://192.0.2.1/share/x.txt",
            "file:////192.0.2.1/share/x.txt",
            r"file:///\\192.0.2.1/share/x.txt",
            r"\\192.0.2.1\share\x.txt:12",
        ] {
            assert!(remote(Path::new(split_pos(t).0)) || t.starts_with("file:"), "{t}");
            assert!(target(t, false, &base).is_none(), "{t}");
        }
        for p in [r"C:\Windows", "src/a.rs", r"\Windows", r"..\x"] {
            assert!(!remote(Path::new(p)), "{p}");
        }
        assert!(target(r"C:\Windows", false, &[]).is_some());
    }

    #[test]
    fn urls_keep_their_query() {
        let u = "open https://claude.ai/oauth/authorize?code=true&client_id=a*b#x. now";
        assert_eq!(at(u, 10).as_deref(), Some("https://claude.ai/oauth/authorize?code=true&client_id=a*b#x"));
        // after the `?` too
        assert_eq!(at(u, 45).as_deref(), Some("https://claude.ai/oauth/authorize?code=true&client_id=a*b#x"));
        assert_eq!(at("(see https://x.dev/a?b=1)", 8).as_deref(), Some("https://x.dev/a?b=1"));
        assert_eq!(at("is https://x.dev/?", 6).as_deref(), Some("https://x.dev/"));
        // a path still ends at them
        assert_eq!(at("dir *.rs src/a.rs?", 11).as_deref(), Some("src/a.rs"));
        assert_eq!(at("x?y/z.rs", 4).as_deref(), Some("y/z.rs"));
        assert_eq!(at("glob *.rs", 5), None);
    }

    /// `grep -n` / `git grep -n` / `rg` output with the match at column 1.
    #[test]
    fn grep_output_links_its_path() {
        let d = std::env::temp_dir().join(format!("devdeck-grep-{}", std::process::id()));
        std::fs::create_dir_all(d.join("src")).unwrap();
        std::fs::write(d.join("src").join("link.rs"), "pub fn x() {}").unwrap();
        let base = [d.clone()];
        let link = |s: &str, col: usize| {
            let c: Vec<char> = s.chars().collect();
            let (st, e, url) = find(&c, col)?;
            let (e, t) = resolve(&c, &[], st, e, url, col, &base)?;
            let Target::Path(p, pos) = t else { return None };
            Some((c[st..e].iter().collect::<String>(), p.ends_with("src/link.rs"), pos))
        };
        assert_eq!(link("src/link.rs:55:pub fn x", 2), Some(("src/link.rs:55".into(), true, Some((55, None)))));
        assert_eq!(link("src/link.rs:55:7:pub", 13), Some(("src/link.rs:55:7".into(), true, Some((55, Some(7))))));
        assert_eq!(link("src/link.rs:55:", 2), Some(("src/link.rs:55".into(), true, Some((55, None)))));
        // the matched text itself isn't the link, nor a path without a line number
        assert_eq!(link("src/link.rs:55:pub", 16), None);
        assert_eq!(link("src/link.rs:pub", 2), None);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// An OSC 8 hyperlink links its cells, also wrapped; only web and mail URLs and local files
    /// link, and its text needn't look like a link.
    #[test]
    fn osc8_hyperlinks() {
        let mut s = crate::term::Screen::new(6, 3);
        s.feed(b"> \x1b]8;;https://x.dev/\x07click me\x1b]8;;\x07 \x1b]8;;javascript:alert(1)\x07js\x1b]8;;\x07");
        let at = |li: usize, col: usize| {
            let (cells, pos, i) = wrapped_cells(&s, li, col)?;
            let (l, t) = hyperlink(&s, &cells, &pos, i, 1, &[])?;
            Some(((l.line, l.s), (l.end, l.e), matches!(t, Target::Url(u) if u == "https://x.dev/")))
        };
        assert_eq!(at(0, 3), Some(((0, 2), (1, 4), true)));
        assert_eq!(at(1, 1), at(0, 3));
        assert_eq!(at(0, 1), None);
        assert_eq!(at(1, 5), None);
        assert_eq!(at(2, 0), None);
        let d = std::env::temp_dir().join(format!("devdeck-osc8-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("a b.txt"), "x").unwrap();
        let uri = format!("file:///{}", d.join("a b.txt").display().to_string().replace('\\', "/").replace(' ', "%20"));
        let mut s = crate::term::Screen::new(20, 2);
        s.feed(format!("\x1b]8;;{uri}\x07a.txt\x1b]8;;\x07 \x1b]8;;file://192.0.2.1/C:/x.txt\x07net\x1b]8;;\x07").as_bytes());
        let (cells, pos, i) = wrapped_cells(&s, 0, 1).unwrap();
        assert!(matches!(hyperlink(&s, &cells, &pos, i, 1, &[]), Some((_, Target::Path(p, None))) if p.ends_with("a b.txt")));
        assert!(hyperlink(&s, &cells, &pos, 7, 1, &[]).is_none());
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A long URL the terminal wrapped is found from either row, and maps back to both.
    #[test]
    fn wrapped_terminal_link() {
        // "> https://" / "x.dev/abcd" / "ef ok", then a line of its own
        let mut s = crate::term::Screen::new(10, 4);
        s.feed(b"> https://x.dev/abcdef ok\r\nhttps://y");
        let hit = |li: usize, col: usize| {
            let (cells, pos, i) = wrapped_cells(&s, li, col)?;
            let chars: Vec<char> = cells.iter().map(|c| c.ch).collect();
            let (st, e, url) = find(&chars, i)?;
            Some((chars[st..e].iter().collect::<String>(), url, pos[st], pos[e - 1]))
        };
        let want = Some(("https://x.dev/abcdef".to_string(), true, (0, 2), (2, 1)));
        assert_eq!(hit(0, 4), want);
        assert_eq!(hit(1, 1), want);
        assert_eq!(hit(2, 1), want);
        assert_eq!(hit(2, 4), None);
        assert_eq!(hit(3, 2), Some(("https://y".to_string(), true, (3, 0), (3, 8))));
        // past the end of a line
        assert!(wrapped_cells(&s, 2, 10).is_none());
    }
}
