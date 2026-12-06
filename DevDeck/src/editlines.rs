//! VS Code's line commands of the editor: Move / Copy Line Up / Down, Delete Line, Expand Line
//! Selection, Toggle Line / Block Comment, Indent / Outdent Line, Go to Bracket (and the box
//! around the bracket matching the one at the caret), Cursor Undo, Trim Trailing Whitespace and
//! the save options that run it, and the line ending / encoding pickers of the status bar.

use crate::app::*;
use crate::editor::{bidx, char_len, col_at_vcol, end_of, text_range, vcol, EditState, Enc, Pos};

/// Chars Go to Bracket and the bracket highlight look through for a match: brackets are matched
/// by a plain scan (not skipping strings and comments, unlike VS Code), kept short so painting
/// stays fast in huge files.
const BRACKET_SCAN: usize = 20_000;

/// (open, close) of a bracket char, and whether it opens.
fn bracket(c: char) -> Option<(char, char, bool)> {
    match c {
        '(' => Some(('(', ')', true)),
        '[' => Some(('[', ']', true)),
        '{' => Some(('{', '}', true)),
        ')' => Some(('(', ')', false)),
        ']' => Some(('[', ']', false)),
        '}' => Some(('{', '}', false)),
        _ => None,
    }
}

/// Lowercase extension of a path ("makefile" for a name without one, "gitignore" for a dot
/// file).
fn ext(path: &str) -> String {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path).to_ascii_lowercase();
    match name.rsplit_once('.') {
        Some((_, e)) => e.to_string(),
        None => name,
    }
}

/// Line comment token of a file, by its extension (a small table of the common languages; VS
/// Code takes it from the language's configuration).
pub fn line_comment(path: &str) -> Option<&'static str> {
    Some(match ext(path).as_str() {
        "c" | "h" | "cc" | "cpp" | "cxx" | "hpp" | "hh" | "hxx" | "cs" | "java" | "js" | "jsx" | "mjs" | "cjs" | "ts" | "tsx" | "mts" | "cts" | "go" | "rs" | "swift" | "kt" | "kts" | "scala"
        | "dart" | "php" | "groovy" | "gradle" | "json" | "jsonc" | "json5" | "scss" | "less" | "proto" | "zig" | "glsl" | "hlsl" => "//",
        "py" | "pyw" | "sh" | "bash" | "zsh" | "fish" | "ps1" | "psm1" | "psd1" | "yaml" | "yml" | "toml" | "rb" | "r" | "pl" | "pm" | "cmake" | "dockerfile" | "makefile" | "mk" | "conf"
        | "gitignore" | "gitattributes" | "editorconfig" | "tf" | "nim" | "jl" | "coffee" => "#",
        "sql" | "lua" | "hs" | "elm" => "--",
        "ini" | "asm" | "clj" | "lisp" | "el" => ";",
        "bat" | "cmd" => "@REM",
        "vb" | "vbs" | "bas" => "'",
        "tex" | "sty" | "cls" | "erl" | "hrl" => "%",
        _ => return None,
    })
}

/// Block comment tokens of a file, by its extension.
pub fn block_comment(path: &str) -> Option<(&'static str, &'static str)> {
    let e = ext(path);
    if line_comment(path) == Some("//") || matches!(e.as_str(), "css" | "sql") {
        return Some(("/*", "*/"));
    }
    match e.as_str() {
        "html" | "htm" | "xhtml" | "xml" | "xaml" | "svg" | "csproj" | "vbproj" | "fsproj" | "props" | "targets" | "resx" | "config" | "md" | "markdown" | "vue" => Some(("<!--", "-->")),
        _ => None,
    }
}

impl FileView {
    /// The lines a line command works on: the selection's (without a last line it only touches
    /// at column 0, like VS Code), or the caret's.
    fn sel_lines(&self) -> (usize, usize) {
        match self.sel() {
            Some((a, b)) if b.0 > a.0 && b.1 == 0 => (a.0, b.0 - 1),
            Some((a, b)) => (a.0, b.0),
            None => (self.ed.cur.0, self.ed.cur.0),
        }
    }

    fn set_sel(&mut self, cur: Pos, anchor: Pos) {
        // past the last line: its end
        let fix = |f: &FileView, p: Pos| {
            if p.0 >= f.lines.len() {
                f.line_end(f.lines.len() - 1)
            } else {
                f.clamp(p)
            }
        };
        self.ed.cur = fix(self, cur);
        self.ed.anchor = fix(self, anchor);
        self.ed.want_vcol = None;
    }

    fn line_end(&self, l: usize) -> Pos {
        (l, char_len(&self.lines[l]))
    }

    /// Move Line Up / Down (Alt+Up / Alt+Down): the selection's lines swap with the line above
    /// / below, in one undo step; the selection moves with them.
    pub fn move_lines(&mut self, up: bool) -> bool {
        let (s, e) = self.sel_lines();
        if (up && s == 0) || (!up && e + 1 >= self.lines.len()) {
            return false;
        }
        let (cur, anchor) = (self.ed.cur, self.ed.anchor);
        let block = self.lines[s..=e].join("\n");
        if up {
            let text = format!("{block}\n{}", self.lines[s - 1]);
            self.edit_range((s - 1, 0), self.line_end(e), &text);
        } else {
            let text = format!("{}\n{block}", self.lines[e + 1]);
            self.edit_range((s, 0), self.line_end(e + 1), &text);
        }
        let d = |p: Pos| if up { (p.0 - 1, p.1) } else { (p.0 + 1, p.1) };
        self.set_sel(d(cur), d(anchor));
        true
    }

    /// Copy Line Up / Down (Shift+Alt+Up / Down): duplicates the selection's lines; the
    /// selection goes to the copy below, or stays on the one above.
    pub fn copy_lines(&mut self, up: bool) -> bool {
        let (s, e) = self.sel_lines();
        let (cur, anchor) = (self.ed.cur, self.ed.anchor);
        let block = self.lines[s..=e].join("\n");
        if up {
            self.edit_range((s, 0), (s, 0), &format!("{block}\n"));
            self.set_sel(cur, anchor);
        } else {
            let end = self.line_end(e);
            self.edit_range(end, end, &format!("\n{block}"));
            let k = e - s + 1;
            self.set_sel((cur.0 + k, cur.1), (anchor.0 + k, anchor.1));
        }
        true
    }

    /// Delete Line (Ctrl+Shift+K): removes the selection's lines; the caret keeps its column on
    /// the line that takes their place.
    pub fn delete_lines(&mut self) -> bool {
        let (s, e) = self.sel_lines();
        let col = self.ed.cur.1;
        let n = self.lines.len();
        let (a, b, l) = if e + 1 < n {
            ((s, 0), (e + 1, 0), s)
        } else if s > 0 {
            (self.line_end(s - 1), self.line_end(e), s - 1)
        } else {
            ((0, 0), self.line_end(e), 0)
        };
        if a == b {
            return false;
        }
        self.edit_range(a, b, "");
        self.set_sel((l, col), (l, col));
        true
    }

    /// Expand Line Selection (Ctrl+L): selects the selection's lines with their line break; a
    /// selection of whole lines grows by the next line.
    pub fn expand_line_selection(&mut self) {
        let (a, b) = self.sel().unwrap_or((self.ed.cur, self.ed.cur));
        let end = if b.0 + 1 < self.lines.len() { (b.0 + 1, 0) } else { self.line_end(b.0) };
        self.ed.anchor = (a.0, 0);
        self.ed.cur = end;
        self.ed.want_vcol = None;
        self.ed.seal = true;
    }

    /// Toggle Line Comment (Ctrl+/) with comment token `tok`, like VS Code: when every non-blank
    /// line of the selection is commented the comments go (with the space after the token);
    /// otherwise the token and a space go in at the smallest indentation of those lines. Blank
    /// lines are left alone, unless all lines are blank.
    pub fn toggle_line_comment(&mut self, tok: &str) -> bool {
        let (s, e) = self.sel_lines();
        let blank = |l: &str| l.trim_matches([' ', '\t']).is_empty();
        // indentation is ASCII: its length in bytes is its length in chars
        let ind = |l: &str| l.len() - l.trim_start_matches([' ', '\t']).len();
        let lines = &self.lines[s..=e];
        let all_blank = lines.iter().all(|l| blank(l));
        let skip = |l: &str| !all_blank && blank(l);
        let remove = !all_blank && lines.iter().filter(|l| !blank(l)).all(|l| l[ind(l)..].starts_with(tok));
        let min_v = lines.iter().filter(|l| !skip(l)).map(|l| vcol(l, ind(l))).min().unwrap_or(0);
        let tok_n = char_len(tok);
        // each line's new text, and (column, chars removed, chars added) of its change
        let mut out: Vec<String> = Vec::with_capacity(lines.len());
        let mut changes: Vec<(usize, usize, usize)> = Vec::with_capacity(lines.len());
        for l in lines {
            if skip(l) {
                out.push(l.clone());
                changes.push((0, 0, 0));
            } else if remove {
                let i = ind(l);
                let n = tok.len() + l[i + tok.len()..].starts_with(' ') as usize;
                out.push(format!("{}{}", &l[..i], &l[i + n..]));
                changes.push((i, tok_n + (n - tok.len()), 0));
            } else {
                let i = col_at_vcol(l, min_v * 2);
                let b = bidx(l, i);
                out.push(format!("{}{tok} {}", &l[..b], &l[b..]));
                changes.push((i, 0, tok_n + 1));
            }
        }
        if out.iter().zip(lines).all(|(o, l)| o == l) {
            return false;
        }
        let (cur, anchor) = (self.ed.cur, self.ed.anchor);
        self.edit_range((s, 0), self.line_end(e), &out.join("\n"));
        // the selection stays on its text
        let adj = |p: Pos| -> Pos {
            if p.0 < s || p.0 > e {
                return p;
            }
            let (at, rem, add) = changes[p.0 - s];
            (p.0, if p.1 >= at + rem { p.1 - rem + add } else if p.1 > at { at } else { p.1 })
        };
        self.set_sel(adj(cur), adj(anchor));
        true
    }

    /// Toggle Block Comment (Shift+Alt+A): removes the block comment the selection is (spaces
    /// around it allowed), or puts the selection in one, selecting the text inside; without a
    /// selection, an empty comment with the caret in it.
    pub fn toggle_block_comment(&mut self, open: &str, close: &str) -> bool {
        let (a, b) = self.sel().unwrap_or((self.ed.cur, self.ed.cur));
        self.block_comment_range(a, b, open, close)
    }

    /// Toggle Line Comment in a language without line comments (HTML, CSS, Markdown): a block
    /// comment around the selection's lines from their first non-blank char, like VS Code.
    pub fn block_comment_lines(&mut self, open: &str, close: &str) -> bool {
        let (s, e) = self.sel_lines();
        let first = self.lines[s].chars().take_while(|c| *c == ' ' || *c == '\t').count();
        let last = char_len(self.lines[e].trim_end_matches([' ', '\t']));
        self.block_comment_range((s, first), (e, last.max(if s == e { first } else { 0 })), open, close)
    }

    fn block_comment_range(&mut self, a: Pos, b: Pos, open: &str, close: &str) -> bool {
        let text = text_range(&self.lines, a, b);
        let ws = [' ', '\t', '\n'];
        let t = text.trim_matches(ws);
        if t.len() >= open.len() + close.len() && t.starts_with(open) && t.ends_with(close) {
            let lead = text.len() - text.trim_start_matches(ws).len();
            let inner = &t[open.len()..t.len() - close.len()];
            let inner = inner.strip_prefix(' ').unwrap_or(inner);
            let inner = inner.strip_suffix(' ').unwrap_or(inner);
            let new = format!("{}{inner}{}", &text[..lead], &text[lead + t.len()..]);
            self.edit_range(a, b, &new);
            let start = end_of(a, &text[..lead]);
            self.set_sel(end_of(start, inner), start);
        } else {
            self.edit_range(a, b, &format!("{open} {text} {close}"));
            let start = (a.0, a.1 + char_len(open) + 1);
            self.set_sel(end_of(start, &text), start);
        }
        true
    }

    /// Calls `hit` on the chars from `p` on (`forward`: the char at `p` and after, otherwise the
    /// chars before `p`), at most BRACKET_SCAN of them and of line breaks, until it returns
    /// true: the position of that char.
    fn scan(&self, p: Pos, forward: bool, mut hit: impl FnMut(char) -> bool) -> Option<Pos> {
        let mut budget = BRACKET_SCAN;
        let (mut l, mut col) = p;
        let mut b = bidx(&self.lines[l], col);
        loop {
            let line = &self.lines[l];
            if forward {
                for ch in line[b..].chars() {
                    if hit(ch) {
                        return Some((l, col));
                    }
                    col += 1;
                    budget = budget.checked_sub(1)?;
                }
                l += 1;
                if l >= self.lines.len() {
                    return None;
                }
                (col, b) = (0, 0);
            } else {
                for ch in line[..b].chars().rev() {
                    col -= 1;
                    if hit(ch) {
                        return Some((l, col));
                    }
                    budget = budget.checked_sub(1)?;
                }
                l = l.checked_sub(1)?;
                (col, b) = (char_len(&self.lines[l]), self.lines[l].len());
            }
            budget = budget.checked_sub(1)?;
        }
    }

    /// The bracket matching bracket `c` at `p`.
    fn match_bracket(&self, p: Pos, c: char) -> Option<Pos> {
        let (open, close, opens) = bracket(c)?;
        let mut depth = 0usize;
        let (same, other) = if opens { (open, close) } else { (close, open) };
        let hit = |ch: char| {
            if ch == same {
                depth += 1;
            } else if ch == other {
                if depth == 0 {
                    return true;
                }
                depth -= 1;
            }
            false
        };
        if opens {
            self.scan((p.0, p.1 + 1), true, hit)
        } else {
            self.scan(p, false, hit)
        }
    }

    /// The bracket next to the caret (the one after it first, like VS Code) and its match.
    pub fn bracket_pair(&self) -> Option<(Pos, Pos)> {
        if !self.ed.editable {
            return None;
        }
        let cur = self.ed.cur;
        let line = &self.lines[cur.0];
        let b = bidx(line, cur.1);
        let after = line[b..].chars().next().map(|c| (c, cur));
        let before = line[..b].chars().next_back().map(|c| (c, (cur.0, cur.1 - 1)));
        [after, before].into_iter().flatten().find_map(|(c, p)| self.match_bracket(p, c).map(|m| (p, m)))
    }

    /// Go to Bracket (Ctrl+Shift+\): from a bracket to its match; elsewhere, to the closing
    /// bracket of the brackets around the caret, or else to the next bracket.
    pub fn jump_to_bracket(&mut self) -> bool {
        let cur = self.ed.cur;
        let touches = |p: Pos| p.0 == cur.0 && (p.1 == cur.1 || p.1 + 1 == cur.1);
        let to = match self.bracket_pair() {
            Some((a, m)) => Some(if touches(m) { a } else { m }),
            None => {
                // the innermost open bracket before the caret that is not closed before it
                let mut depth = [0usize; 3];
                let kind = |c: char| "([{".find(c).or_else(|| ")]}".find(c));
                let open = self.scan(cur, false, |c| match (bracket(c), kind(c)) {
                    (Some((_, _, false)), Some(k)) => {
                        depth[k] += 1;
                        false
                    }
                    (Some((_, _, true)), Some(k)) if depth[k] > 0 => {
                        depth[k] -= 1;
                        false
                    }
                    (Some(_), _) => true,
                    _ => false,
                });
                let enclosing = open.and_then(|p| {
                    let c = self.lines[p.0][bidx(&self.lines[p.0], p.1)..].chars().next()?;
                    self.match_bracket(p, c)
                });
                enclosing.or_else(|| self.scan(cur, true, |c| bracket(c).is_some()))
            }
        };
        let Some(p) = to else { return false };
        self.ed.cur = p;
        self.ed.anchor = p;
        self.ed.want_vcol = None;
        self.ed.seal = true;
        true
    }

    /// Trim Trailing Whitespace (also `files.trimTrailingWhitespace` on save): one undo step.
    pub fn trim_trailing_whitespace(&mut self) -> bool {
        let trailing = |l: &String| l.len() > l.trim_end_matches([' ', '\t']).len();
        let Some(s) = self.lines.iter().position(trailing) else { return false };
        let e = self.lines.iter().rposition(trailing).unwrap_or(s);
        let text = self.lines[s..=e].iter().map(|l| l.trim_end_matches([' ', '\t'])).collect::<Vec<_>>().join("\n");
        let (cur, anchor) = (self.ed.cur, self.ed.anchor);
        self.edit_range((s, 0), self.line_end(e), &text);
        self.set_sel(cur, anchor);
        true
    }

    /// `files.insertFinalNewline` on save: a line break after the last line when it has text.
    pub fn insert_final_newline(&mut self) -> bool {
        let end = self.line_end(self.lines.len() - 1);
        if end.1 == 0 {
            return false;
        }
        let (cur, anchor) = (self.ed.cur, self.ed.anchor);
        self.edit_range(end, end, "\n");
        self.set_sel(cur, anchor);
        true
    }
}

impl App {
    /// Runs an editor command (a key or the Command Palette) on the active file; false when
    /// `c` is not one.
    pub fn editor_cmd(&mut self, c: Cmd) -> bool {
        match c {
            Cmd::ToggleTrimOnSave => {
                self.st.trim_trailing_ws = !self.st.trim_trailing_ws;
                self.st.save();
                self.info(if self.st.trim_trailing_ws { "Trailing whitespace is trimmed when saving a file." } else { "Trailing whitespace is no longer trimmed when saving a file." });
                return true;
            }
            Cmd::ToggleFinalNewline => {
                self.st.final_newline = !self.st.final_newline;
                self.st.save();
                self.info(if self.st.final_newline { "A final newline is inserted when saving a file." } else { "A final newline is no longer inserted when saving a file." });
                return true;
            }
            Cmd::ChangeEol => {
                self.pick_eol();
                return true;
            }
            Cmd::ChangeEncoding => {
                self.pick_encoding();
                return true;
            }
            _ => {}
        }
        let is_cmd = matches!(
            c,
            Cmd::MoveLinesUp | Cmd::MoveLinesDown | Cmd::CopyLinesUp | Cmd::CopyLinesDown | Cmd::DeleteLines | Cmd::ExpandLineSelection | Cmd::CommentLine | Cmd::BlockComment | Cmd::IndentLines | Cmd::OutdentLines | Cmd::JumpToBracket | Cmd::CursorUndo | Cmd::TrimWhitespace
        );
        if !is_cmd {
            return false;
        }
        let Some(f) = self.fv() else { return true };
        let version = f.ed.version;
        let path = f.path.clone();
        match c {
            Cmd::MoveLinesUp => f.move_lines(true),
            Cmd::MoveLinesDown => f.move_lines(false),
            Cmd::CopyLinesUp => f.copy_lines(true),
            Cmd::CopyLinesDown => f.copy_lines(false),
            Cmd::DeleteLines => f.delete_lines(),
            Cmd::ExpandLineSelection => {
                f.expand_line_selection();
                true
            }
            Cmd::CommentLine => match (line_comment(&path), block_comment(&path)) {
                (Some(t), _) => f.toggle_line_comment(t),
                (None, Some((o, cl))) => f.block_comment_lines(o, cl),
                _ => false,
            },
            Cmd::BlockComment => block_comment(&path).is_some_and(|(o, cl)| f.toggle_block_comment(o, cl)),
            Cmd::IndentLines | Cmd::OutdentLines => {
                f.shift_lines(c == Cmd::OutdentLines);
                true
            }
            Cmd::JumpToBracket => f.jump_to_bracket(),
            Cmd::CursorUndo => f.cursor_undo(),
            _ => f.trim_trailing_whitespace(),
        };
        if f.ed.version != version {
            self.after_edit();
        } else {
            self.after_move();
        }
        true
    }

    /// Alt shortcuts of the editor: Alt+Up / Down move lines, Shift+Alt+Up / Down copy them,
    /// Shift+Alt+A toggles a block comment.
    pub fn editor_alt_key(&mut self, vk: u16) -> bool {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{VK_CONTROL, VK_SHIFT};
        if !self.editor_focused() || crate::key_down(VK_CONTROL) {
            return false;
        }
        let c = match (vk, crate::key_down(VK_SHIFT)) {
            (0x26, false) => Cmd::MoveLinesUp,
            (0x28, false) => Cmd::MoveLinesDown,
            (0x26, true) => Cmd::CopyLinesUp,
            (0x28, true) => Cmd::CopyLinesDown,
            (0x41, true) => Cmd::BlockComment,
            _ => return false,
        };
        self.editor_cmd(c)
    }

    /// The status bar's line ending item (Change End of Line Sequence): LF or CRLF for saving
    /// the file, as an undoable change.
    pub fn pick_eol(&mut self) {
        let Some(f) = self.fv() else { return };
        let crlf = f.ed.crlf;
        let items = vec![pi("LF", "", '\0', "lf"), pi("CRLF", "", '\0', "crlf")];
        self.open_pick("Select End of Line Sequence", items, crate::quickopen::PickMode::Other, |a, it| {
            if let Some(f) = a.fv() {
                f.set_eol(it.data == "crlf");
            }
            a.after_edit();
        });
        self.select_pick(crlf as usize);
    }

    /// The status bar's encoding item (Change File Encoding): Reopen with Encoding or Save with
    /// Encoding, then the encoding.
    pub fn pick_encoding(&mut self) {
        let MainView::File(f) = &self.view else { return };
        if f.change.is_some() || !f.conflicts.is_empty() {
            return;
        }
        let mut items = vec![pi("Reopen with Encoding", "", '\0', "reopen")];
        if f.ed.editable {
            items.push(pi("Save with Encoding", "", '\0', "save"));
        }
        let cur = f.ed.enc;
        self.open_pick("Select Action", items, crate::quickopen::PickMode::Other, move |a, it| {
            let save = it.data == "save";
            let encs = [Enc::Utf8, Enc::Utf8Bom, Enc::Utf16Le, Enc::Utf16Be];
            let items = encs.iter().enumerate().map(|(i, e)| pi(e.label(), if *e == cur { "Current Encoding" } else { "" }, '\0', i.to_string())).collect();
            let title = if save { "Select File Encoding to Save with" } else { "Select File Encoding to Reopen File" };
            a.open_pick(title, items, crate::quickopen::PickMode::Other, move |a, it| {
                let enc = encs[it.data.parse::<usize>().unwrap_or(0).min(3)];
                if save {
                    a.save_with_encoding(enc);
                } else {
                    a.reopen_with_encoding(enc);
                }
            });
            a.select_pick(encs.iter().position(|e| *e == cur).unwrap_or(0));
        });
    }

    /// Selects row `i` of the quick pick just opened.
    fn select_pick(&mut self, i: usize) {
        if let Some(Overlay { kind: OverlayKind::Pick { sel, items, .. } }) = &mut self.overlay {
            *sel = i.min(items.len().saturating_sub(1));
        }
    }

    fn save_with_encoding(&mut self, enc: Enc) {
        let Some(f) = self.fv() else { return };
        f.ed.enc = enc;
        let i = self.tab_active;
        self.save_tab(i, false);
        self.invalidate();
    }

    /// Reads the active file again, decoded with `enc` (like VS Code, only without unsaved
    /// changes).
    fn reopen_with_encoding(&mut self, enc: Enc) {
        let Some(root) = self.folder() else { return };
        let MainView::File(f) = &self.view else { return };
        if f.ed.dirty() {
            self.info("The file is dirty. Please save it first before reopening it with another encoding.");
            return;
        }
        let (title, path, cur) = (f.title.clone(), f.path.clone(), f.ed.cur);
        let bytes = match std::fs::read(root.join(&path)) {
            Ok(b) => b,
            Err(e) => return self.error(format!("Unable to read '{path}': {e}")),
        };
        let (text, lossless) = crate::editor::decode_as(&bytes, enc);
        let (lines, crlf) = crate::explorer::split_lines(&text);
        // a file that doesn't decode cleanly is shown read-only: saving would change its bytes
        let mut ed = EditState::new(&lines, enc, crlf, lossless);
        let l = cur.0.min(lines.len() - 1);
        ed.cur = (l, cur.1.min(char_len(&lines[l])));
        ed.anchor = ed.cur;
        let mtime = crate::explorer::mtime(&root, &path);
        // a load of this tab still running is older than this
        self.view_gen += 1;
        self.mark_tab_gen(self.view_gen);
        self.view = MainView::File(FileView { title, path, lines, conflicts: Vec::new(), change: None, mtime, ed, nav: None });
        self.reveal_caret();
        self.invalidate();
    }
}

#[cfg(test)]
mod tests {
    use crate::editor::tests::view;

    fn text(f: &crate::app::FileView) -> String {
        f.lines.join("\n")
    }

    #[test]
    fn move_and_copy_lines() {
        let mut f = view("a\nb\nc");
        f.move_to((1, 1), false);
        assert!(f.move_lines(true));
        assert_eq!(text(&f), "b\na\nc");
        assert_eq!(f.ed.cur, (0, 1));
        assert!(!f.move_lines(true));
        // a selection of whole lines (ending at column 0) moves those lines only
        f.move_to((0, 0), false);
        f.move_to((2, 0), true);
        assert!(f.move_lines(false));
        assert_eq!(text(&f), "c\nb\na");
        assert_eq!((f.ed.anchor, f.ed.cur), ((1, 0), (2, 1)));
        f.undo();
        assert_eq!(text(&f), "b\na\nc");
        let mut f = view("x\ny");
        f.move_to((0, 1), false);
        f.copy_lines(false);
        assert_eq!(text(&f), "x\nx\ny");
        assert_eq!(f.ed.cur, (1, 1));
        f.copy_lines(true);
        assert_eq!(text(&f), "x\nx\nx\ny");
        assert_eq!(f.ed.cur, (1, 1));
    }

    #[test]
    fn delete_and_expand_lines() {
        let mut f = view("one\ntwo\nthree");
        f.move_to((1, 2), false);
        f.delete_lines();
        assert_eq!(text(&f), "one\nthree");
        assert_eq!(f.ed.cur, (1, 2));
        f.delete_lines();
        assert_eq!(text(&f), "one");
        assert_eq!(f.ed.cur, (0, 2));
        let mut f = view("a\nb\nc");
        f.move_to((0, 1), false);
        f.expand_line_selection();
        assert_eq!(f.selected_text().as_deref(), Some("a\n"));
        f.expand_line_selection();
        assert_eq!(f.selected_text().as_deref(), Some("a\nb\n"));
        f.expand_line_selection();
        f.expand_line_selection();
        assert_eq!(f.selected_text().as_deref(), Some("a\nb\nc"));
    }

    #[test]
    fn line_comments_toggle_at_the_smallest_indentation() {
        let mut f = view("    a\n\n  b\nc");
        f.move_to((0, 0), false);
        f.move_to((2, 3), true);
        assert!(f.toggle_line_comment("//"));
        assert_eq!(text(&f), "  //   a\n\n  // b\nc");
        // the selection keeps its text
        assert_eq!(f.ed.cur, (2, 6));
        assert!(f.toggle_line_comment("//"));
        assert_eq!(text(&f), "    a\n\n  b\nc");
        assert_eq!(f.ed.cur, (2, 3));
        // one line not commented: all get a comment
        let mut f = view("# x\ny");
        f.select_all();
        f.toggle_line_comment("#");
        assert_eq!(text(&f), "# # x\n# y");
        // an empty line alone gets one
        let mut f = view("");
        f.toggle_line_comment("--");
        assert_eq!(text(&f), "-- ");
        assert_eq!(super::line_comment("src/main.rs"), Some("//"));
        assert_eq!(super::line_comment("Makefile"), Some("#"));
        assert_eq!(super::line_comment("a/.gitignore"), Some("#"));
        assert_eq!(super::line_comment("x.html"), None);
        assert_eq!(super::block_comment("x.html"), Some(("<!--", "-->")));
    }

    #[test]
    fn block_comments_toggle() {
        let mut f = view("let x = 1;");
        f.move_to((0, 4), false);
        f.move_to((0, 5), true);
        f.toggle_block_comment("/*", "*/");
        assert_eq!(text(&f), "let /* x */ = 1;");
        assert_eq!(f.selected_text().as_deref(), Some("x"));
        f.move_to((0, 4), false);
        f.move_to((0, 11), true);
        f.toggle_block_comment("/*", "*/");
        assert_eq!(text(&f), "let x = 1;");
        let mut f = view("  <p>hi</p>  ");
        f.block_comment_lines("<!--", "-->");
        assert_eq!(text(&f), "  <!-- <p>hi</p> -->  ");
        f.block_comment_lines("<!--", "-->");
        assert_eq!(text(&f), "  <p>hi</p>  ");
    }

    #[test]
    fn brackets_match_and_jump() {
        let mut f = view("f(a[1], {\n  b\n})");
        f.move_to((0, 1), false);
        assert_eq!(f.bracket_pair(), Some(((0, 1), (2, 1))));
        assert!(f.jump_to_bracket());
        assert_eq!(f.ed.cur, (2, 1));
        assert!(f.jump_to_bracket());
        assert_eq!(f.ed.cur, (0, 1));
        // after a bracket: that one
        f.move_to((0, 9), false);
        assert_eq!(f.bracket_pair(), Some(((0, 8), (2, 0))));
        // inside brackets: to the closing one around the caret
        f.move_to((1, 3), false);
        assert_eq!(f.bracket_pair(), None);
        f.jump_to_bracket();
        assert_eq!(f.ed.cur, (2, 0));
        let mut f = view("x ) (");
        f.move_to((0, 1), false);
        assert_eq!(f.bracket_pair(), None);
    }

    #[test]
    fn cursor_undo_and_save_participants() {
        let mut f = view("ab  \ncd\t\nef");
        f.track_cursor();
        f.move_to((1, 1), false);
        f.track_cursor();
        f.move_to((2, 2), false);
        f.track_cursor();
        assert!(f.cursor_undo());
        assert_eq!(f.ed.cur, (1, 1));
        assert!(f.cursor_undo());
        assert_eq!(f.ed.cur, (0, 0));
        assert!(!f.cursor_undo());
        assert!(f.trim_trailing_whitespace());
        assert_eq!(text(&f), "ab\ncd\nef");
        assert!(f.insert_final_newline());
        assert_eq!(text(&f), "ab\ncd\nef\n");
        assert!(!f.insert_final_newline());
        f.undo();
        f.undo();
        assert_eq!(text(&f), "ab  \ncd\t\nef");
    }
}
