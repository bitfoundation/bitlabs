//! Command line handling, modeled on `code.exe`:
//!
//!   devdeck [options] [paths...]
//!
//! A path may be a repository folder, any folder inside it, its `.git` folder,
//! or a file inside it (the file's diff is opened). Relative paths such as `.`
//! are resolved against the current directory. Each additional path opens in
//! its own window.

use std::path::{Path, PathBuf};

#[derive(Default, Debug)]
pub struct Cli {
    pub paths: Vec<String>,
    pub help: bool,
    pub version: bool,
    /// -n / --new-window: without paths, an empty window instead of the last folder.
    pub new_window: bool,
    pub install_menu: bool,
    pub uninstall_menu: bool,
    pub unknown: Vec<String>,
}

pub const USAGE: &str = "DevDeck - a native, ultra-light Git client for Windows

Usage: devdeck.exe [options] [paths...]

  [paths...]                   A Git repository folder, any folder or file inside one,
                               or its .git folder. Relative paths (e.g. \".\") are
                               resolved against the current directory. A file opens
                               its diff. Each extra path opens in a new window.

Options:
  -h, --help                   Print usage.
  -v, --version                Print version.
  -n, --new-window             Open an empty window instead of the last folder
                               (every path gets its own window anyway).
  --install-context-menu       Add \"Open with DevDeck\" to the Explorer menu of folders,
                               folder backgrounds, drives and files (current user).
  --uninstall-context-menu     Remove the Explorer menu entries.
";

pub fn parse<I: IntoIterator<Item = String>>(args: I) -> Cli {
    let mut c = Cli::default();
    let mut only_paths = false;
    for a in args {
        if !only_paths && a == "--" {
            only_paths = true;
            continue;
        }
        if !only_paths && (a.starts_with("--") || (a.starts_with('-') && a.len() == 2) || (a.starts_with('/') && a.len() == 2 && a != "/.")) {
            match a.as_str() {
                "-h" | "--help" | "/?" | "/h" => c.help = true,
                "-v" | "--version" => c.version = true,
                "-n" | "--new-window" => c.new_window = true,
                "-r" | "--reuse-window" => {}
                "--install-context-menu" => c.install_menu = true,
                "--uninstall-context-menu" => c.uninstall_menu = true,
                _ => c.unknown.push(a),
            }
            continue;
        }
        // `"C:\a b\" "C:\c"` arrives as one argument, `C:\a b" C:\c` (the `\"` escapes the
        // quote); a path can't contain `"`, so each part is a path of its own
        for part in a.split('"') {
            let p = clean_arg(part);
            if !p.is_empty() {
                c.paths.push(p);
            }
        }
    }
    c
}

/// Fixes common Windows quoting artifacts, e.g. `"C:\repo\"` arrives as `C:\repo"`.
pub fn clean_arg(a: &str) -> String {
    let s = a.trim().trim_matches('"').trim();
    // only a URL is percent-encoded: a folder may really be named `My%20Project`
    let s = file_url_path(s).unwrap_or_else(|| s.to_string());
    // a drive root such as Explorer's `"D:\"` arrives as `D:"`; a bare `D:` would mean the
    // current directory on that drive
    let b = s.as_bytes();
    if b.len() == 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        return format!("{s}\\");
    }
    s
}

#[cfg(test)]
mod quoting_tests {
    use super::*;

    #[test]
    fn clean_arg_quoting() {
        assert_eq!(clean_arg(r#"C:\repo""#), r"C:\repo");
        assert_eq!(clean_arg(r#"D:""#), r"D:\");
        assert_eq!(clean_arg("d:"), r"d:\");
        assert_eq!(clean_arg("file:///C:/a%20b"), r"C:\a b");
        assert_eq!(clean_arg("FILE:///c:/a%23b/%C3%A9"), r"c:\a#b\é");
        assert_eq!(clean_arg("file://server/share/x"), r"\\server\share\x");
        assert_eq!(clean_arg("file://localhost/C:/x"), r"C:\x");
        assert_eq!(percent_decode("100%"), "100%");
        assert_eq!(percent_decode("%4"), "%4");
        assert_eq!(percent_decode("a%zzb%41"), "a%zzbA");
        assert_eq!(clean_arg("."), ".");
        assert_eq!(clean_arg(r"C:\My%20Project"), r"C:\My%20Project");
        let c = parse([r#"C:\a b" C:\c"#.to_string()]);
        assert_eq!(c.paths, vec![r"C:\a b".to_string(), r"C:\c".to_string()]);
    }
}

/// The Windows path of a `file:` URL (`file:///C:/a%20b` is `C:\a b`, `file://server/share`
/// is `\\server\share`), percent-decoded as UTF-8; None for anything else.
pub fn file_url_path(u: &str) -> Option<String> {
    let rest = u.get(..7).filter(|p| p.eq_ignore_ascii_case("file://")).map(|_| &u[7..])?;
    // file:///C:/x has an empty host; file://localhost/C:/x names this machine
    let local = rest.strip_prefix('/').or_else(|| rest.get(..10).filter(|h| h.eq_ignore_ascii_case("localhost/")).map(|_| &rest[10..]));
    let p = match local {
        Some(local) => local.to_string(),
        None => format!("//{rest}"),
    };
    Some(percent_decode(&p).replace('/', "\\"))
}

/// Decodes `%XX` escapes as UTF-8 bytes; a `%` not followed by two hex digits stays as it is.
pub fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let hex = |i: usize| b.get(i).and_then(|&c| (c as char).to_digit(16));
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            if let (Some(h), Some(l)) = (hex(i + 1), hex(i + 2)) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Strips the `\\?\` verbatim prefix produced by `canonicalize`.
pub fn simplify(p: PathBuf) -> PathBuf {
    let s = p.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    if let Some(rest) = s.strip_prefix(r"\\?\") {
        return PathBuf::from(rest);
    }
    p
}

/// Resolved target of a command line path.
#[derive(Debug, PartialEq)]
pub struct Target {
    /// Folder to open (the repository is discovered from it); for a file, its repository's
    /// root (or its own folder when it isn't in one).
    pub folder: PathBuf,
    /// File inside the folder whose changes should be shown, if a file was given.
    pub file: Option<PathBuf>,
}

pub fn resolve(arg: &str, cwd: &Path) -> Result<Target, String> {
    let raw = PathBuf::from(arg);
    let abs = if raw.is_absolute() { raw } else { cwd.join(raw) };
    // absolute (resolves `.` and `..`), not canonicalize: that turns a mapped or subst drive
    // into its UNC / real path, which cmd can't start in and the recent list doesn't match
    let abs = std::path::absolute(&abs).ok().filter(|p| p.exists()).map(simplify).ok_or_else(|| format!("Path '{}' does not exist.", abs.display()))?;
    if abs.is_file() {
        // a file opens its repository (its changes are shown), else its own folder
        let dir = abs.parent().map(Path::to_path_buf).unwrap_or_else(|| abs.clone());
        let folder = crate::git::toplevel(&dir).unwrap_or(dir);
        return Ok(Target { folder, file: Some(abs) });
    }
    // the .git folder itself (or something inside it) -> its working tree
    let mut cur: Option<&Path> = Some(&abs);
    while let Some(p) = cur {
        if p.file_name().map(|n| n.eq_ignore_ascii_case(".git")).unwrap_or(false) {
            if let Some(parent) = p.parent() {
                return Ok(Target { folder: parent.to_path_buf(), file: None });
            }
        }
        cur = p.parent();
    }
    Ok(Target { folder: abs, file: None })
}

// ------------------------------------------------------------ console output

/// Writes to the console of the parent process (when started from a terminal);
/// returns false when there is none (e.g. started from Explorer).
pub fn print_to_parent_console(text: &str) -> bool {
    use std::io::Write;
    use windows_sys::Win32::System::Console::{AttachConsole, GetStdHandle, ATTACH_PARENT_PROCESS, STD_OUTPUT_HANDLE};
    unsafe {
        // redirected / piped stdout (e.g. `devdeck --version > v.txt`, Git Bash, CI)
        let h = GetStdHandle(STD_OUTPUT_HANDLE);
        if !h.is_null() && h != windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE {
            let mut out = std::io::stdout();
            if out.write_all(text.as_bytes()).is_ok() && out.flush().is_ok() {
                return true;
            }
        }
        if AttachConsole(ATTACH_PARENT_PROCESS) == 0 {
            return false;
        }
    }
    match std::fs::OpenOptions::new().write(true).open("CONOUT$") {
        Ok(mut f) => {
            let _ = f.write_all(format!("\r\n{}", text.replace('\n', "\r\n")).as_bytes());
            true
        }
        Err(_) => false,
    }
}

pub fn message_box(title: &str, text: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONINFORMATION, MB_OK};
    let t = crate::win::wz(title);
    let m = crate::win::wz(text);
    unsafe {
        MessageBoxW(std::ptr::null_mut(), m.as_ptr(), t.as_ptr(), MB_OK | MB_ICONINFORMATION);
    }
}

pub fn output(title: &str, text: &str) {
    if !print_to_parent_console(text) {
        message_box(title, text);
    }
}

// --------------------------------------------------------- Explorer context menu

fn set_reg(key: &str, value: Option<&str>, data: &str) -> bool {
    use windows_sys::Win32::System::Registry::{RegCloseKey, RegCreateKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_WRITE, REG_OPTION_NON_VOLATILE, REG_SZ};
    let k = crate::win::wz(key);
    let v = value.map(crate::win::wz);
    let d = crate::win::wz(data);
    unsafe {
        let mut h: HKEY = std::ptr::null_mut();
        if RegCreateKeyExW(HKEY_CURRENT_USER, k.as_ptr(), 0, std::ptr::null(), REG_OPTION_NON_VOLATILE, KEY_WRITE, std::ptr::null(), &mut h, std::ptr::null_mut()) != 0 {
            return false;
        }
        let r = RegSetValueExW(h, v.as_ref().map(|x| x.as_ptr()).unwrap_or(std::ptr::null()), 0, REG_SZ, d.as_ptr() as *const u8, (d.len() * 2) as u32);
        RegCloseKey(h);
        r == 0
    }
}

/// "Open with DevDeck" entries (key under HKCU, placeholder of the clicked item): folders,
/// a folder's background, drives, and files (`*`), which open the file's repository with the
/// file's changes shown. `%V` is the folder (also of a background click), `%1` the file.
const MENU_KEYS: [(&str, &str); 4] = [
    (r"Software\Classes\Directory\shell\DevDeck", "%V"),
    (r"Software\Classes\Directory\Background\shell\DevDeck", "%V"),
    (r"Software\Classes\Drive\shell\DevDeck", "%V"),
    (r"Software\Classes\*\shell\DevDeck", "%1"),
];
/// Keys written by versions released under the old "GitGui" name.
const LEGACY_MENU_KEYS: [&str; 2] = [r"Software\Classes\Directory\shell\GitGui", r"Software\Classes\Directory\Background\shell\GitGui"];

pub fn install_context_menu() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    // replaces the entry of the old "GitGui" name instead of showing both
    delete_keys(LEGACY_MENU_KEYS.iter().copied());
    let exe = exe.display().to_string();
    for (key, arg) in MENU_KEYS {
        let ok = set_reg(key, None, "Open with DevDeck") && set_reg(key, Some("Icon"), &exe) && set_reg(&format!(r"{key}\command"), None, &menu_command(&exe, arg));
        if !ok {
            return Err(format!("Unable to write registry key HKCU\\{key}"));
        }
    }
    refresh_shell_icons();
    Ok(())
}

/// The command line of a menu entry: the exe and the clicked item, both quoted (a drive root
/// arrives as `D:"`, which `clean_arg` repairs).
fn menu_command(exe: &str, arg: &str) -> String {
    format!("\"{exe}\" \"{arg}\"")
}

pub fn uninstall_context_menu() {
    delete_keys(MENU_KEYS.iter().map(|(k, _)| *k).chain(LEGACY_MENU_KEYS.iter().copied()));
    refresh_shell_icons();
}

/// Explorer caches icons by file path, so a rebuilt devdeck.exe at the same path keeps showing
/// its old icon (on the file and on the context menu entry). Tells the shell that associations
/// and icons changed, which drops those cached images.
fn refresh_shell_icons() {
    use windows_sys::Win32::UI::Shell::{SHChangeNotify, SHCNE_ASSOCCHANGED, SHCNF_IDLIST};
    unsafe {
        SHChangeNotify(SHCNE_ASSOCCHANGED as i32, SHCNF_IDLIST, std::ptr::null(), std::ptr::null());
    }
}

fn delete_keys<'a>(keys: impl Iterator<Item = &'a str>) {
    use windows_sys::Win32::System::Registry::{RegDeleteTreeW, HKEY_CURRENT_USER};
    for key in keys {
        let k = crate::win::wz(key);
        unsafe {
            RegDeleteTreeW(HKEY_CURRENT_USER, k.as_ptr());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn context_menu_keys() {
        let keys: Vec<&str> = MENU_KEYS.iter().map(|(k, _)| *k).collect();
        assert_eq!(keys, [r"Software\Classes\Directory\shell\DevDeck", r"Software\Classes\Directory\Background\shell\DevDeck", r"Software\Classes\Drive\shell\DevDeck", r"Software\Classes\*\shell\DevDeck"]);
        // files pass the file itself, the others the folder
        assert_eq!(MENU_KEYS.iter().filter(|(_, a)| *a == "%1").count(), 1);
        assert!(MENU_KEYS.iter().all(|(k, _)| k.starts_with(r"Software\Classes\") && k.ends_with(r"\shell\DevDeck")));
        assert_eq!(menu_command(r"C:\Tools\devdeck.exe", "%1"), r#""C:\Tools\devdeck.exe" "%1""#);
        // a drive root from the Drive entry comes back as the drive
        assert_eq!(parse([r#"D:""#.to_string()]).paths, [r"D:\"]);
    }

    #[test]
    fn parses_flags_and_paths() {
        let c = parse(args(&["-n", ".", "--", "-weird-name", "--help"]));
        assert_eq!(c.paths, vec![".", "-weird-name", "--help"]);
        assert!(!c.help);
        let c = parse(args(&["--version", "C:\\repo\""]));
        assert!(c.version);
        assert_eq!(c.paths, vec!["C:\\repo\\"[..7].to_string()]);
    }

    #[test]
    fn resolves_relative_git_dir_and_files() {
        let root = std::env::temp_dir().join(format!("devdeck-cli-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join(".git").join("refs")).unwrap();
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("src").join("a.txt"), "x").unwrap();
        let canon = root.clone();

        assert_eq!(resolve(".", &root).unwrap(), Target { folder: canon.clone(), file: None });
        assert_eq!(resolve("src", &root).unwrap().folder, canon.join("src"));
        assert_eq!(resolve(".git", &root).unwrap(), Target { folder: canon.clone(), file: None });
        assert_eq!(resolve(".git\\refs", &root).unwrap().folder, canon);
        let t = resolve("src\\a.txt", &root).unwrap();
        assert_eq!(t.folder, canon.join("src"));
        assert_eq!(t.file, Some(canon.join("src").join("a.txt")));
        assert!(resolve("missing", &root).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn opens_the_repository_of_a_file() {
        let root = std::env::temp_dir().join(format!("devdeck-cli-file-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("src").join("ui")).unwrap();
        crate::git::exec(&root, &["init", "-q"]).unwrap();
        std::fs::write(root.join("src").join("ui").join("b.rs"), "x").unwrap();
        let t = resolve("src\\ui\\b.rs", &root).unwrap();
        // the repository's root (as git gives it), not the file's folder
        let top = crate::git::toplevel(&root).unwrap();
        assert_eq!(t.folder, top);
        assert!(crate::repos::same(&t.folder, &std::fs::canonicalize(&root).map(simplify).unwrap()), "{t:?}");
        assert_eq!(t.file, Some(root.join("src").join("ui").join("b.rs")));
        let _ = std::fs::remove_dir_all(&root);
    }
}
