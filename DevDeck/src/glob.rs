//! Glob patterns of the Search view's "files to include" / "files to exclude" boxes, like
//! VS Code's: comma-separated patterns with `*` (within a folder), `**` (any folders), `?`,
//! `[a-z]` / `[!a-z]` and `{a,b}`. A pattern matches at any depth unless it starts with `./`
//! (relative to the open folder), and a folder's pattern also matches everything in it, so
//! `src` keeps every file under any `src` folder. Matching ignores case, like Windows paths.

#[derive(Debug)]
enum Tok {
    Lit(char),
    /// `?`: one character other than '/'.
    One,
    /// `*`: any characters other than '/'.
    Star,
    /// `**`: any characters.
    Any,
    /// `**/`: any number of whole folders, none included.
    Dirs,
    /// `[...]`: (ranges, negated).
    Class(Vec<(char, char)>, bool),
}

/// Brace expansions of one pattern are capped, so `{a,b}{c,d}...` can't explode.
const MAX_ALTS: usize = 256;

/// The patterns of one box.
#[derive(Debug, Default)]
pub struct Globs(Vec<Vec<Tok>>);

/// Splits at the commas that aren't inside braces.
fn split_top(s: &str) -> Vec<&str> {
    let (mut out, mut depth, mut from) = (Vec::new(), 0i32, 0);
    for (i, c) in s.char_indices() {
        match c {
            '{' => depth += 1,
            '}' => depth -= 1,
            ',' if depth <= 0 => {
                out.push(&s[from..i]);
                from = i + 1;
            }
            _ => {}
        }
    }
    out.push(&s[from..]);
    out
}

/// `{a,b}` alternatives, nested ones too: "x.{rs,toml}" gives "x.rs" and "x.toml".
fn expand(p: &str, out: &mut Vec<String>) {
    if out.len() >= MAX_ALTS {
        return;
    }
    let Some(open) = p.find('{') else {
        out.push(p.to_string());
        return;
    };
    let mut depth = 0;
    let close = p[open..].char_indices().find(|&(_, c)| {
        depth += match c {
            '{' => 1,
            '}' => -1,
            _ => 0,
        };
        depth == 0
    });
    let Some((len, _)) = close else {
        // no closing brace: a plain character
        out.push(p.to_string());
        return;
    };
    let (head, inner, tail) = (&p[..open], &p[open + 1..open + len], &p[open + len + 1..]);
    for alt in split_top(inner) {
        expand(&format!("{head}{alt}{tail}"), out);
    }
}

fn compile(p: &str) -> Vec<Tok> {
    let c: Vec<char> = p.chars().collect();
    let mut v = Vec::new();
    let mut i = 0;
    while i < c.len() {
        match c[i] {
            '*' => {
                let n = c[i..].iter().take_while(|&&x| x == '*').count();
                i += n;
                if n == 1 {
                    v.push(Tok::Star);
                } else if c.get(i) == Some(&'/') {
                    v.push(Tok::Dirs);
                    i += 1;
                } else {
                    v.push(Tok::Any);
                }
                continue;
            }
            '?' => v.push(Tok::One),
            '[' => {
                if let Some(len) = c[i + 1..].iter().skip(1).position(|&x| x == ']').map(|k| k + 1) {
                    let body = &c[i + 1..i + 1 + len];
                    let neg = matches!(body.first(), Some('!' | '^'));
                    let body = if neg { &body[1..] } else { body };
                    let mut ranges = Vec::new();
                    let mut k = 0;
                    while k < body.len() {
                        if k + 2 < body.len() && body[k + 1] == '-' {
                            ranges.push((body[k], body[k + 2]));
                            k += 3;
                        } else {
                            ranges.push((body[k], body[k]));
                            k += 1;
                        }
                    }
                    v.push(Tok::Class(ranges, neg));
                    i += len + 2;
                    continue;
                }
                v.push(Tok::Lit('['));
            }
            ch => v.push(Tok::Lit(ch)),
        }
        i += 1;
    }
    v
}

/// Whether `toks` match all of `s`: a table over the tokens (from the last) and the
/// positions in `s`, so a pattern with many stars still takes linear time per token.
fn matches(toks: &[Tok], s: &[char]) -> bool {
    let n = s.len();
    // next[j]: the tokens after the current one match s[j..]
    let mut next = vec![false; n + 1];
    next[n] = true;
    for t in toks.iter().rev() {
        let mut cur = vec![false; n + 1];
        match t {
            Tok::Star | Tok::Any => {
                for j in (0..=n).rev() {
                    cur[j] = next[j] || (j < n && (matches!(t, Tok::Any) || s[j] != '/') && cur[j + 1]);
                }
            }
            Tok::Dirs => {
                // skips nothing, or everything up to and including a '/'
                let mut skip = false;
                for j in (0..=n).rev() {
                    if j < n && s[j] == '/' && next[j + 1] {
                        skip = true;
                    }
                    cur[j] = next[j] || skip;
                }
            }
            Tok::One => (0..n).for_each(|j| cur[j] = s[j] != '/' && next[j + 1]),
            Tok::Lit(c) => (0..n).for_each(|j| cur[j] = s[j] == *c && next[j + 1]),
            Tok::Class(r, neg) => (0..n).for_each(|j| cur[j] = s[j] != '/' && r.iter().any(|&(a, b)| a <= s[j] && s[j] <= b) != *neg && next[j + 1]),
        }
        next = cur;
    }
    next[0]
}

impl Globs {
    pub fn new(text: &str) -> Globs {
        let mut v = Vec::new();
        for part in split_top(&text.to_lowercase()) {
            let p = part.trim().replace('\\', "/");
            let p = p.trim_end_matches('/');
            if p.is_empty() {
                continue;
            }
            // "./src" is relative to the folder, anything else matches at any depth
            let p = match p.strip_prefix("./").or_else(|| p.strip_prefix('/')) {
                Some(rel) => rel.to_string(),
                None if p.starts_with("**") => p.to_string(),
                None => format!("**/{p}"),
            };
            let mut alts = Vec::new();
            expand(&p, &mut alts);
            for a in alts {
                // a folder's pattern also matches what is inside it
                v.push(compile(&format!("{a}/**")));
                v.push(compile(&a));
            }
        }
        Globs(v)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// A '/' separated path relative to the folder matches one of the patterns.
    pub fn matches(&self, path: &str) -> bool {
        let s: Vec<char> = path.to_lowercase().chars().collect();
        self.0.iter().any(|t| matches(t, &s))
    }
}

/// The files the include and exclude boxes keep.
#[derive(Debug, Default)]
pub struct Filter {
    include: Globs,
    exclude: Globs,
}

impl Filter {
    pub fn new(include: &str, exclude: &str) -> Filter {
        Filter { include: Globs::new(include), exclude: Globs::new(exclude) }
    }

    pub fn keeps(&self, path: &str) -> bool {
        (self.include.is_empty() || self.include.matches(path)) && !self.exclude.matches(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(p: &str, path: &str) -> bool {
        Globs::new(p).matches(path)
    }

    #[test]
    fn stars_and_folders() {
        assert!(m("*.rs", "a.rs"));
        assert!(m("*.rs", "src/deep/a.rs"));
        assert!(!m("*.rs", "a.rsx"));
        assert!(m("src", "src/a.rs"));
        assert!(m("src", "x/src/b/c.rs"));
        assert!(!m("src", "srcx/a.rs"));
        assert!(m("./src", "src/a.rs"));
        assert!(!m("./src", "x/src/a.rs"));
        assert!(m("./src/", "src/a/b.rs"));
        assert!(m("src/**/*.ts", "src/a.ts"));
        assert!(m("src/**/*.ts", "src/x/y/a.ts"));
        assert!(!m("src/*.ts", "src/x/a.ts"));
        assert!(m("**/node_modules", "web/node_modules/x/y.js"));
        assert!(m("src\\ui", "src/ui/a.rs"));
        assert!(m("*.RS", "Main.rs"));
        assert!(m("*", "a/b.txt"));
        assert!(m("a****b", "a/x/b"));
    }

    #[test]
    fn single_chars_classes_and_braces() {
        assert!(m("?.md", "a.md"));
        assert!(!m("?.md", "ab.md"));
        assert!(m("[ab].txt", "b.txt"));
        assert!(!m("[ab].txt", "c.txt"));
        assert!(m("[!ab].txt", "c.txt"));
        assert!(m("file[0-9].rs", "file7.rs"));
        assert!(m("{a,b}.txt", "a.txt"));
        assert!(m("{a,b}.txt", "x/b.txt"));
        assert!(!m("{a,b}.txt", "c.txt"));
        assert!(m("*.{rs,to{ml,ol}}", "Cargo.toml"));
        assert!(m("*.{rs,to{ml,ol}}", "x.tool"));
        assert!(m("[a", "[a"));
        assert!(m("{a", "{a"));
    }

    #[test]
    fn comma_lists_and_filter() {
        let g = Globs::new(" *.md , *.txt,, ");
        assert!(g.matches("README.md") && g.matches("a/b.txt") && !g.matches("a.rs"));
        assert!(Globs::new("  ").is_empty());
        let f = Filter::new("src, tests", "*.md");
        assert!(f.keeps("src/a.rs"));
        assert!(f.keeps("tests/x.rs"));
        assert!(!f.keeps("docs/a.rs"));
        assert!(!f.keeps("src/README.md"));
        assert!(Filter::new("", "").keeps("anything"));
        assert!(!Filter::new("", "target").keeps("target/debug/x"));
    }
}
