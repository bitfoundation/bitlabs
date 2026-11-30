//! Unified diff parsing, side-by-side row layout and partial (line / block) patch building.

use std::collections::HashSet;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LK {
    Ctx,
    Add,
    Del,
    NoNl,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DLine {
    pub kind: LK,
    /// Raw line content without the +/-/space prefix (may contain a trailing '\r').
    pub text: String,
    pub old: u32,
    pub new: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Hunk {
    pub old_start: u32,
    pub old_len: u32,
    pub new_start: u32,
    pub new_len: u32,
    pub section: String,
    pub lines: Vec<DLine>,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct FileDiff {
    pub header: Vec<String>,
    pub hunks: Vec<Hunk>,
    pub binary: bool,
}

pub type LineId = (usize, usize);

fn parse_range(s: &str) -> (u32, u32) {
    let (a, b) = s.split_once(',').unwrap_or((s, "1"));
    (a.parse().unwrap_or(0), b.parse().unwrap_or(1))
}

pub fn parse(text: &str) -> FileDiff {
    let mut fd = FileDiff::default();
    let mut cur: Option<Hunk> = None;
    let (mut o, mut n) = (0u32, 0u32);
    for raw in text.split('\n') {
        // a second file section (a type change prints a deletion and a creation): its header
        // lines would read as changed lines, and its hunks would mix with the first one's
        if cur.is_some() && raw.starts_with("diff ") {
            break;
        }
        if let Some(rest) = raw.strip_prefix("@@ ") {
            if let Some(h) = cur.take() {
                fd.hunks.push(h);
            }
            // @@ -a,b +c,d @@ section
            let end = rest.find(" @@").unwrap_or(rest.len());
            let ranges = &rest[..end];
            let section = rest.get(end + 3..).unwrap_or("").trim().to_string();
            let mut it = ranges.split(' ');
            let (os, ol) = parse_range(it.next().unwrap_or("-0").trim_start_matches('-'));
            let (ns, nl) = parse_range(it.next().unwrap_or("+0").trim_start_matches('+'));
            o = os;
            n = ns;
            cur = Some(Hunk { old_start: os, old_len: ol, new_start: ns, new_len: nl, section, lines: Vec::new() });
            continue;
        }
        match cur.as_mut() {
            None => {
                if raw.starts_with("Binary files") || raw.starts_with("GIT binary patch") {
                    fd.binary = true;
                }
                if !raw.is_empty() {
                    fd.header.push(raw.to_string());
                }
            }
            Some(h) => {
                if raw.is_empty() {
                    continue;
                }
                let (k, body) = raw.split_at(1);
                match k {
                    " " => {
                        h.lines.push(DLine { kind: LK::Ctx, text: body.to_string(), old: o, new: n });
                        o += 1;
                        n += 1;
                    }
                    "+" => {
                        h.lines.push(DLine { kind: LK::Add, text: body.to_string(), old: 0, new: n });
                        n += 1;
                    }
                    "-" => {
                        h.lines.push(DLine { kind: LK::Del, text: body.to_string(), old: o, new: 0 });
                        o += 1;
                    }
                    "\\" => h.lines.push(DLine { kind: LK::NoNl, text: raw.to_string(), old: 0, new: 0 }),
                    _ => {}
                }
            }
        }
    }
    if let Some(h) = cur.take() {
        fd.hunks.push(h);
    }
    fd
}

/// One rendered row of the diff view.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub left: Option<LineId>,
    pub right: Option<LineId>,
    pub block: Option<usize>,
    /// Separator row shown between hunks (compact mode): index of the following hunk.
    pub sep: Option<usize>,
}

/// A contiguous run of added/removed lines.
#[derive(Clone, Debug)]
pub struct Block {
    pub lines: Vec<LineId>,
    pub first_row: usize,
}

pub fn build_rows(fd: &FileDiff, inline: bool) -> (Vec<Row>, Vec<Block>) {
    let mut rows = Vec::new();
    let mut blocks: Vec<Block> = Vec::new();
    for (hi, h) in fd.hunks.iter().enumerate() {
        if hi > 0 || h.old_start > 1 || h.new_start > 1 {
            rows.push(Row { left: None, right: None, block: None, sep: Some(hi) });
        }
        let mut li = 0;
        while li < h.lines.len() {
            let l = &h.lines[li];
            match l.kind {
                LK::Ctx => {
                    rows.push(Row { left: Some((hi, li)), right: if inline { None } else { Some((hi, li)) }, block: None, sep: None });
                    li += 1;
                }
                LK::NoNl => li += 1,
                LK::Add | LK::Del => {
                    // collect a change block
                    let start = li;
                    let mut dels = Vec::new();
                    let mut adds = Vec::new();
                    while li < h.lines.len() && matches!(h.lines[li].kind, LK::Add | LK::Del | LK::NoNl) {
                        match h.lines[li].kind {
                            LK::Del => dels.push((hi, li)),
                            LK::Add => adds.push((hi, li)),
                            _ => {}
                        }
                        li += 1;
                    }
                    let bi = blocks.len();
                    let mut lines: Vec<LineId> = (start..li).filter(|&x| h.lines[x].kind != LK::NoNl).map(|x| (hi, x)).collect();
                    lines.sort();
                    blocks.push(Block { lines, first_row: rows.len() });
                    if inline {
                        for d in &dels {
                            rows.push(Row { left: Some(*d), right: None, block: Some(bi), sep: None });
                        }
                        for a in &adds {
                            rows.push(Row { left: Some(*a), right: None, block: Some(bi), sep: None });
                        }
                    } else {
                        let n = dels.len().max(adds.len());
                        for k in 0..n {
                            rows.push(Row { left: dels.get(k).copied(), right: adds.get(k).copied(), block: Some(bi), sep: None });
                        }
                    }
                }
            }
        }
    }
    (rows, blocks)
}

/// The diff with each change block's lines in side-by-side pairs (first deleted line, first
/// added line, second deleted line...) instead of git's order (all deleted lines, then all
/// added ones), and the selection mapped onto it. A patch of some lines of a block then keeps
/// each line where it was: with git's order, an unselected deleted line kept as context would
/// land before every selected added line, so staging row 1 of `a b` -> `A B` would give
/// `b A` instead of `A b`. Blocks with a "No newline" marker keep git's order.
fn pair_lines(fd: &FileDiff, selected: &HashSet<LineId>) -> (FileDiff, HashSet<LineId>) {
    let mut out = FileDiff { header: fd.header.clone(), hunks: Vec::with_capacity(fd.hunks.len()), binary: fd.binary };
    let mut sel = HashSet::with_capacity(selected.len());
    for (hi, h) in fd.hunks.iter().enumerate() {
        let mut order: Vec<usize> = Vec::with_capacity(h.lines.len());
        let mut li = 0;
        while li < h.lines.len() {
            if h.lines[li].kind == LK::Ctx {
                order.push(li);
                li += 1;
                continue;
            }
            let start = li;
            while li < h.lines.len() && h.lines[li].kind != LK::Ctx {
                li += 1;
            }
            let block = start..li;
            if block.clone().any(|k| h.lines[k].kind == LK::NoNl) {
                order.extend(block);
                continue;
            }
            let dels: Vec<usize> = block.clone().filter(|&k| h.lines[k].kind == LK::Del).collect();
            let adds: Vec<usize> = block.filter(|&k| h.lines[k].kind == LK::Add).collect();
            for k in 0..dels.len().max(adds.len()) {
                order.extend(dels.get(k));
                order.extend(adds.get(k));
            }
        }
        let mut lines = Vec::with_capacity(h.lines.len());
        for (new, &old) in order.iter().enumerate() {
            lines.push(h.lines[old].clone());
            if selected.contains(&(hi, old)) {
                sel.insert((hi, new));
            }
        }
        out.hunks.push(Hunk { lines, section: h.section.clone(), ..*h });
    }
    (out, sel)
}

/// Builds a patch containing only the selected change lines.
/// `reverse == false`: patch is applied forward onto the old side (staging).
/// `reverse == true`: patch is applied with `-R` onto the new side (unstaging / reverting).
pub fn build_patch(fd: &FileDiff, selected: &HashSet<LineId>, reverse: bool) -> Option<String> {
    let (paired, sel) = pair_lines(fd, selected);
    let (fd, selected) = (&paired, &sel);
    let mut out = String::new();
    let has = |p: &str| fd.header.iter().any(|h| h.starts_with(p));
    let partial = fd.hunks.iter().enumerate().any(|(hi, h)| h.lines.iter().enumerate().any(|(li, l)| matches!(l.kind, LK::Add | LK::Del) && !selected.contains(&(hi, li))));
    // A partial patch leaves the file on both sides: staging some lines of a deleted file, or
    // unstaging some lines of an added one, is a modification, not a deletion. Unstaging lines
    // of a staged rename must not undo the rename, so both sides name the new path.
    let keep_file = partial && (has("new file mode") && reverse || has("deleted file mode") && !reverse);
    let renamed = has("rename from") || has("copy from");
    let side = |p: &str| fd.header.iter().find_map(|h| h.strip_prefix(p)).filter(|s| !s.starts_with('"'));
    let path = side("+++ b/").or_else(|| side("--- a/"));
    for h in &fd.header {
        let line = match path {
            Some(_) if keep_file && (h.starts_with("new file mode") || h.starts_with("deleted file mode")) => continue,
            // some lines only: a mode change (chmod +x) isn't one of them
            _ if partial && (h.starts_with("old mode") || h.starts_with("new mode")) => continue,
            Some(p) if h.starts_with("--- ") && (renamed || keep_file && h == "--- /dev/null") => format!("--- a/{p}"),
            Some(p) if h.starts_with("+++ ") && keep_file && h == "+++ /dev/null" => format!("+++ b/{p}"),
            Some(p) if h.starts_with("diff --git") && renamed => {
                let p = p.trim_end_matches('\t');
                format!("diff --git a/{p} b/{p}")
            }
            _ if h.starts_with("diff --git") || h.starts_with("---") || h.starts_with("+++") || h.starts_with("new file mode") || h.starts_with("deleted file mode") || h.starts_with("old mode") || h.starts_with("new mode") => h.clone(),
            _ => continue,
        };
        out.push_str(&line);
        out.push('\n');
    }
    let mut any = false;
    let mut delta: i64 = 0;
    for (hi, h) in fd.hunks.iter().enumerate() {
        let has = h.lines.iter().enumerate().any(|(li, l)| matches!(l.kind, LK::Add | LK::Del) && selected.contains(&(hi, li)));
        if !has {
            continue;
        }
        let mut body = String::new();
        let (mut oc, mut nc) = (0u32, 0u32);
        let mut last_kept = false;
        for (li, l) in h.lines.iter().enumerate() {
            let sel = selected.contains(&(hi, li));
            let emit: Option<char> = match l.kind {
                LK::Ctx => Some(' '),
                LK::Add => {
                    if sel {
                        Some('+')
                    } else if reverse {
                        Some(' ')
                    } else {
                        None
                    }
                }
                LK::Del => {
                    if sel {
                        Some('-')
                    } else if reverse {
                        None
                    } else if matches!(h.lines.get(li + 1), Some(n) if n.kind == LK::NoNl) && h.lines.iter().enumerate().skip(li + 2).any(|(k, n)| n.kind == LK::Add && selected.contains(&(hi, k))) {
                        // the old side's last line has no newline and lines are added after
                        // it: as context the patch would be corrupt, so it gains its newline
                        body.push_str(&format!("-{}\n{}\n+{}\n", l.text, h.lines[li + 1].text, l.text));
                        oc += 1;
                        nc += 1;
                        last_kept = false;
                        continue;
                    } else {
                        Some(' ')
                    }
                }
                LK::NoNl => {
                    // reverse: a restored old last line followed by unselected added lines (now
                    // context) needs its newline, or git apply glues the next line onto it
                    let restored_before_ctx = reverse
                        && li > 0
                        && h.lines[li - 1].kind == LK::Del
                        && selected.contains(&(hi, li - 1))
                        && h.lines.iter().enumerate().skip(li + 1).any(|(k, n)| n.kind == LK::Add && !selected.contains(&(hi, k)));
                    if last_kept && !restored_before_ctx {
                        body.push_str(&l.text);
                        body.push('\n');
                    }
                    continue;
                }
            };
            match emit {
                Some(c) => {
                    match c {
                        ' ' => {
                            oc += 1;
                            nc += 1;
                        }
                        '+' => nc += 1,
                        _ => oc += 1,
                    }
                    body.push(c);
                    body.push_str(&l.text);
                    body.push('\n');
                    last_kept = true;
                }
                None => last_kept = false,
            }
        }
        let (os, ns) = if reverse {
            let ns = h.new_start as i64;
            ((ns - delta).max(0), ns)
        } else {
            let os = h.old_start as i64;
            (os, (os + delta).max(if nc > 0 { 1 } else { 0 }))
        };
        delta += nc as i64 - oc as i64;
        out.push_str(&format!("@@ -{},{} +{},{} @@\n", os, oc, ns, nc));
        out.push_str(&body);
        any = true;
    }
    if any {
        Some(out)
    } else {
        None
    }
}

/// All change lines of the diff (used for whole-file operations in tests).
pub fn all_change_lines(fd: &FileDiff) -> HashSet<LineId> {
    let mut s = HashSet::new();
    for (hi, h) in fd.hunks.iter().enumerate() {
        for (li, l) in h.lines.iter().enumerate() {
            if matches!(l.kind, LK::Add | LK::Del) {
                s.insert((hi, li));
            }
        }
    }
    s
}

// ---------------------------------------------------------------- conflicts

#[derive(Clone, Debug)]
pub struct Conflict {
    pub start: usize,
    pub base: Option<usize>,
    pub mid: usize,
    pub end: usize,
}

/// A conflict marker line: exactly seven marker characters, then a space or the line's end
/// (longer runs are content, or the inner markers of a recursive merge's base).
fn marker(l: &str, c: u8) -> bool {
    let b = l.as_bytes();
    b.len() >= 7 && b[..7].iter().all(|&x| x == c) && (b.len() == 7 || b[7] == b' ')
}

pub fn parse_conflicts(lines: &[&str]) -> Vec<Conflict> {
    let mut v = Vec::new();
    let mut start = None;
    let mut base = None;
    let mut mid = None;
    for (i, l) in lines.iter().enumerate() {
        let l = l.trim_end_matches('\r');
        if marker(l, b'<') {
            start = Some(i);
            base = None;
            mid = None;
        } else if marker(l, b'|') && start.is_some() && mid.is_none() {
            base = Some(i);
        } else if l == "=======" && start.is_some() && mid.is_none() {
            mid = Some(i);
        } else if marker(l, b'>') && mid.is_some() {
            v.push(Conflict { start: start.unwrap(), base, mid: mid.unwrap(), end: i });
            start = None;
            mid = None;
        }
    }
    v
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Accept {
    Current,
    Incoming,
    Both,
}

/// Resolves the conflict block starting at `start_line` in `text`.
pub fn resolve_conflict(text: &str, start_line: usize, accept: Accept) -> String {
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let plain: Vec<&str> = lines.iter().map(|l| l.trim_end_matches('\n')).collect();
    let Some(c) = parse_conflicts(&plain).into_iter().find(|c| c.start == start_line) else { return text.to_string() };
    let cur_end = c.base.unwrap_or(c.mid);
    let mut out = String::new();
    for l in &lines[..c.start] {
        out.push_str(l);
    }
    if matches!(accept, Accept::Current | Accept::Both) {
        for l in &lines[c.start + 1..cur_end] {
            out.push_str(l);
        }
    }
    if matches!(accept, Accept::Incoming | Accept::Both) {
        for l in &lines[c.mid + 1..c.end] {
            out.push_str(l);
        }
    }
    for l in &lines[c.end + 1..] {
        out.push_str(l);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const D: &str = "diff --git a/f.txt b/f.txt\nindex 1..2 100644\n--- a/f.txt\n+++ b/f.txt\n@@ -1,4 +1,4 @@\n a\n-b\n+B\n c\n-d\n+D\n";

    #[test]
    fn parses() {
        let fd = parse(D);
        assert_eq!(fd.hunks.len(), 1);
        assert_eq!(fd.hunks[0].lines.len(), 6);
        assert_eq!(fd.hunks[0].lines[2].new, 2);
    }

    #[test]
    fn rows_side_by_side() {
        let fd = parse(D);
        let (rows, blocks) = build_rows(&fd, false);
        assert_eq!(blocks.len(), 2);
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[1].left, Some((0, 1)));
        assert_eq!(rows[1].right, Some((0, 2)));
    }

    #[test]
    fn forward_partial_patch() {
        let fd = parse(D);
        let sel: HashSet<LineId> = [(0, 1), (0, 2)].into_iter().collect();
        let p = build_patch(&fd, &sel, false).unwrap();
        assert!(p.contains("@@ -1,4 +1,4 @@\n a\n-b\n+B\n c\n d\n"), "{p}");
    }

    #[test]
    fn reverse_partial_patch() {
        let fd = parse(D);
        let sel: HashSet<LineId> = [(0, 4), (0, 5)].into_iter().collect();
        let p = build_patch(&fd, &sel, true).unwrap();
        assert!(p.contains("@@ -1,4 +1,4 @@\n a\n B\n c\n-d\n+D\n"), "{p}");
    }

    /// Applies a unified diff body to `old` (hunks in order, no fuzz), for checking patches.
    fn apply(old: &[&str], patch: &str) -> Vec<String> {
        let fd = parse(patch);
        let mut out: Vec<String> = Vec::new();
        let mut at = 0usize;
        for h in &fd.hunks {
            let start = (h.old_start.max(1) - 1) as usize;
            out.extend(old[at..start].iter().map(|s| s.to_string()));
            at = start;
            for l in &h.lines {
                match l.kind {
                    LK::Ctx => {
                        assert_eq!(old[at], l.text, "context mismatch in {patch}");
                        out.push(l.text.clone());
                        at += 1;
                    }
                    LK::Del => {
                        assert_eq!(old[at], l.text, "deleted line mismatch in {patch}");
                        at += 1;
                    }
                    LK::Add => out.push(l.text.clone()),
                    LK::NoNl => {}
                }
            }
        }
        out.extend(old[at..].iter().map(|s| s.to_string()));
        out
    }

    #[test]
    fn partial_lines_of_a_block_stay_in_place() {
        // x a b y -> x A B y, as git prints it: both deletions, then both additions
        let d = "diff --git a/f b/f\n--- a/f\n+++ b/f\n@@ -1,4 +1,4 @@\n x\n-a\n-b\n+A\n+B\n y\n";
        let fd = parse(d);
        let (rows, _) = build_rows(&fd, false);
        let row = |r: usize| -> HashSet<LineId> { [rows[r].left, rows[r].right].into_iter().flatten().collect() };
        let (old, new) = (["x", "a", "b", "y"], ["x", "A", "B", "y"]);
        // staging row 1 (a | A) onto the old side
        assert_eq!(apply(&old, &build_patch(&fd, &row(1), false).unwrap()), ["x", "A", "b", "y"]);
        // staging row 2 (b | B)
        assert_eq!(apply(&old, &build_patch(&fd, &row(2), false).unwrap()), ["x", "a", "B", "y"]);
        // reverting row 2 in the working tree: the reverse patch applied to the new side
        let rev = build_patch(&fd, &row(2), true).unwrap();
        let swapped: String = rev
            .lines()
            .map(|l| match l.as_bytes().first() {
                Some(b'+') if !l.starts_with("+++") => format!("-{}", &l[1..]),
                Some(b'-') if !l.starts_with("---") => format!("+{}", &l[1..]),
                _ => l.to_string(),
            })
            .map(|l| l + "\n")
            .collect();
        assert_eq!(apply(&new, &swapped), ["x", "A", "b", "y"]);
    }

    #[test]
    fn conflicts() {
        let t = "x\n<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> b\ny\n";
        assert_eq!(resolve_conflict(t, 1, Accept::Current), "x\nours\ny\n");
        assert_eq!(resolve_conflict(t, 1, Accept::Incoming), "x\ntheirs\ny\n");
        assert_eq!(resolve_conflict(t, 1, Accept::Both), "x\nours\ntheirs\ny\n");
    }
}
