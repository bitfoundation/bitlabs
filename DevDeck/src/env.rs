//! Keeps this process's environment variables in step with the user's and the system's.
//!
//! A process gets its environment once, when it starts. An installer or updater that changes
//! a variable (such as the Codex installer, which puts its own folder at the front of the user
//! PATH) writes it to the registry, so a terminal or an agent session started from a DevDeck
//! that was already running would still see the old values (and start an old copy of a CLI)
//! until DevDeck restarts. [`refresh`] reads the variables from the registry again, as a
//! process started now would get them, and applies what changed since the last read; a
//! variable that only this process has (set by the shell DevDeck was started from) stays.

use std::collections::HashMap;
use std::sync::Mutex;

/// The registry's variables at the last read, by upper-case name: (name, value).
type Vars = HashMap<String, (String, String)>;

static LAST: Mutex<Option<Vars>> = Mutex::new(None);

/// Records the registry's variables as they are when DevDeck starts, for [`refresh`] to compare
/// with.
pub fn init() {
    let vars = registry_vars();
    *LAST.lock().unwrap_or_else(|e| e.into_inner()) = vars;
}

/// Applies to this process (and so to every process it starts from now on) the variables the
/// registry changed since the last read.
pub fn refresh() {
    let Some(new) = registry_vars() else { return };
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(old) = last.as_ref() {
        let current = |name: &str| std::env::var(name).ok();
        for change in changes(old, &new, current) {
            match change {
                (name, Some(value)) => std::env::set_var(name, value),
                (name, None) => std::env::remove_var(name),
            }
        }
    }
    *last = Some(new);
}

/// What to set (Some) or remove (None) to bring this process's variables from the registry's
/// `old` values to its `new` ones; `current` gives this process's value of a variable. The PATH
/// keeps, in front, the folders this process has that `old` did not.
fn changes(old: &Vars, new: &Vars, current: impl Fn(&str) -> Option<String>) -> Vec<(String, Option<String>)> {
    let mut out = Vec::new();
    for (key, (name, value)) in new {
        let before = old.get(key).map(|(_, v)| v.as_str());
        if before == Some(value.as_str()) {
            continue;
        }
        let value = match (key.as_str(), current(name)) {
            ("PATH", Some(path)) => merge_path(&path, before.unwrap_or(""), value),
            _ => value.clone(),
        };
        out.push((name.clone(), Some(value)));
    }
    for (key, (name, _)) in old {
        if !new.contains_key(key) {
            out.push((name.clone(), None));
        }
    }
    out.sort();
    out
}

/// The registry's new PATH `new`, after the folders of this process's PATH `path` that its old
/// PATH `old` did not have (added by the shell DevDeck was started from). Each folder once.
fn merge_path(path: &str, old: &str, new: &str) -> String {
    let norm = |d: &str| d.trim().trim_end_matches(['\\', '/']).to_lowercase();
    let old: Vec<String> = old.split(';').map(norm).collect();
    let mut seen = std::collections::HashSet::new();
    let own = path.split(';').filter(|d| !old.contains(&norm(d)));
    own.chain(new.split(';')).filter(|d| !d.trim().is_empty() && seen.insert(norm(d))).collect::<Vec<_>>().join(";")
}

/// The variables a process started now would get: the system's and the user's from the
/// registry, expanded, with the user's PATH after the system's (`CreateEnvironmentBlock`).
fn registry_vars() -> Option<Vars> {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::Security::{TOKEN_DUPLICATE, TOKEN_QUERY};
    use windows_sys::Win32::System::Environment::{CreateEnvironmentBlock, DestroyEnvironmentBlock};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    unsafe {
        let mut token: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY | TOKEN_DUPLICATE, &mut token) == 0 {
            return None;
        }
        let mut block: *mut core::ffi::c_void = std::ptr::null_mut();
        let ok = CreateEnvironmentBlock(&mut block, token, 0);
        CloseHandle(token);
        if ok == 0 || block.is_null() {
            return None;
        }
        // `name=value\0` strings, ended by an empty one
        let mut vars = Vars::new();
        let mut p = block as *const u16;
        loop {
            let mut n = 0;
            while *p.add(n) != 0 {
                n += 1;
            }
            if n == 0 {
                break;
            }
            let s = String::from_utf16_lossy(std::slice::from_raw_parts(p, n));
            // skip the per-drive current directories (`=C:=C:\`)
            if let Some((name, value)) = s.split_once('=').filter(|(name, _)| !name.is_empty()) {
                vars.insert(name.to_uppercase(), (name.to_string(), value.to_string()));
            }
            p = p.add(n + 1);
        }
        DestroyEnvironmentBlock(block);
        Some(vars)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vars(v: &[(&str, &str)]) -> Vars {
        v.iter().map(|(n, x)| (n.to_uppercase(), (n.to_string(), x.to_string()))).collect()
    }

    #[test]
    fn path_takes_new_folders_and_keeps_own() {
        // the Codex installer put its folder first; the shell DevDeck started from added C:\tools
        let path = r"C:\tools;C:\Windows;C:\WinGet\Links";
        let old = r"C:\Windows;C:\WinGet\Links";
        let new = r"C:\Windows;C:\Codex\bin;C:\WinGet\Links";
        assert_eq!(merge_path(path, old, new), r"C:\tools;C:\Windows;C:\Codex\bin;C:\WinGet\Links");
        // a folder removed from the registry goes, also when spelled differently here
        assert_eq!(merge_path(r"c:\windows\;C:\Old", r"C:\Windows;C:\Old", r"C:\Windows"), r"C:\Windows");
        // each folder once, no empty entries
        assert_eq!(merge_path(r"C:\a;;C:\b", r"C:\b", r"C:\a;C:\b;"), r"C:\a;C:\b");
    }

    #[test]
    fn applies_only_what_the_registry_changed() {
        let old = vars(&[("Path", r"C:\Windows"), ("JAVA_HOME", r"C:\jdk17"), ("GONE", "1"), ("SAME", "x")]);
        let new = vars(&[("Path", r"C:\Codex\bin;C:\Windows"), ("JAVA_HOME", r"C:\jdk21"), ("NEW", "2"), ("SAME", "x")]);
        // SAME was overridden by the shell DevDeck started from, and the registry kept it: it stays
        let current = |n: &str| match n {
            "Path" => Some(r"C:\venv;C:\Windows".to_string()),
            "SAME" => Some("mine".to_string()),
            _ => None,
        };
        let c = changes(&old, &new, current);
        assert_eq!(
            c,
            [
                ("GONE".to_string(), None),
                ("JAVA_HOME".to_string(), Some(r"C:\jdk21".to_string())),
                ("NEW".to_string(), Some("2".to_string())),
                ("Path".to_string(), Some(r"C:\venv;C:\Codex\bin;C:\Windows".to_string())),
            ]
        );
        assert!(changes(&new, &new, current).is_empty());
    }

    #[test]
    fn reads_the_registry() {
        let v = registry_vars().expect("CreateEnvironmentBlock");
        assert!(v.contains_key("PATH") && v.contains_key("SYSTEMROOT"));
        assert!(v.keys().all(|k| !k.is_empty() && !k.starts_with('=')));
    }
}
