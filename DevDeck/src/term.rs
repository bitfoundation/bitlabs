//! Integrated terminal: Windows ConPTY backend + a compact VT/xterm emulator.
//!
//! The shell runs attached to a pseudo console. A reader thread blocks in
//! `ReadFile` on the output pipe (zero CPU when idle) and hands bytes to the UI
//! thread, which feeds them through [`Screen::feed`].

use std::collections::VecDeque;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};

use windows_sys::Win32::Foundation::{CloseHandle, DuplicateHandle, DUPLICATE_SAME_ACCESS, HANDLE, HWND};
use windows_sys::Win32::Storage::FileSystem::{ReadFile, WriteFile};
use windows_sys::Win32::System::Console::{ClosePseudoConsole, CreatePseudoConsole, ResizePseudoConsole, COORD, HPCON};
use windows_sys::Win32::System::Pipes::CreatePipe;
use windows_sys::Win32::System::Threading::*;
use windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW;

// ================================================================== backend

pub enum TermEvent {
    Data(Vec<u8>),
    Exited,
}

pub struct Pty {
    /// The pseudo console, 0 once closed. ConPTY keeps its output pipe open after the
    /// process exits until the pseudo console is closed, so a waiter thread closes it when the
    /// process ends (the reader then drains the last output and sees the end of the pipe), and
    /// `Drop` closes it otherwise; the lock keeps `resize` from using a closed one.
    hpc: Arc<Mutex<HPCON>>,
    input: HANDLE,
    process: HANDLE,
    pub pid: u32,
}

unsafe impl Send for Pty {}

impl Pty {
    /// Starts `cmdline` attached to a new pseudo console of `cols` x `rows`.
    pub fn spawn(cmdline: &str, cwd: &Path, cols: u16, rows: u16, hwnd: HWND, msg: u32, pending: Arc<AtomicBool>) -> Result<(Pty, Receiver<TermEvent>), String> {
        unsafe {
            let (mut in_read, mut in_write, mut out_read, mut out_write): (HANDLE, HANDLE, HANDLE, HANDLE) = (std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
            if CreatePipe(&mut in_read, &mut in_write, std::ptr::null(), 0) == 0 || CreatePipe(&mut out_read, &mut out_write, std::ptr::null(), 0) == 0 {
                return Err("Unable to create pipes".into());
            }
            let mut hpc: HPCON = 0;
            let size = COORD { X: cols.max(2) as i16, Y: rows.max(1) as i16 };
            let hr = CreatePseudoConsole(size, in_read, out_write, 0, &mut hpc);
            // the pseudo console owns duplicates of these now
            CloseHandle(in_read);
            CloseHandle(out_write);
            if hr < 0 {
                CloseHandle(in_write);
                CloseHandle(out_read);
                return Err(format!("CreatePseudoConsole failed (0x{hr:08X}). Windows 10 1809 or later is required."));
            }

            let mut attr_size = 0usize;
            InitializeProcThreadAttributeList(std::ptr::null_mut(), 1, 0, &mut attr_size);
            let mut attr_buf = vec![0u8; attr_size];
            let attrs = attr_buf.as_mut_ptr() as LPPROC_THREAD_ATTRIBUTE_LIST;
            if InitializeProcThreadAttributeList(attrs, 1, 0, &mut attr_size) == 0
                || UpdateProcThreadAttribute(attrs, 0, PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize, hpc as *const _, std::mem::size_of::<HPCON>(), std::ptr::null_mut(), std::ptr::null())
                    == 0
            {
                ClosePseudoConsole(hpc);
                CloseHandle(in_write);
                CloseHandle(out_read);
                return Err("Unable to set up the pseudo console attribute".into());
            }
            let mut si: STARTUPINFOEXW = std::mem::zeroed();
            si.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
            // do not let the child inherit our own (possibly redirected) std handles
            si.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
            si.lpAttributeList = attrs;
            let mut pi: PROCESS_INFORMATION = std::mem::zeroed();
            let mut cmd: Vec<u16> = cmdline.encode_utf16().chain(std::iter::once(0)).collect();
            let dir: Vec<u16> = cwd.as_os_str().to_string_lossy().encode_utf16().chain(std::iter::once(0)).collect();
            let ok = CreateProcessW(
                std::ptr::null(),
                cmd.as_mut_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                0,
                EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT,
                std::ptr::null(),
                if cwd.is_dir() { dir.as_ptr() } else { std::ptr::null() },
                &si.StartupInfo,
                &mut pi,
            );
            DeleteProcThreadAttributeList(attrs);
            if ok == 0 {
                let err = std::io::Error::last_os_error();
                ClosePseudoConsole(hpc);
                CloseHandle(in_write);
                CloseHandle(out_read);
                return Err(format!("Unable to start '{cmdline}': {err}"));
            }
            CloseHandle(pi.hThread);
            let hpc = Arc::new(Mutex::new(hpc));
            // the end of the process closes the pseudo console, so the reader sees the end of
            // the output and reports the exit (with no waiter it would wait for `Drop`)
            let mut wait: HANDLE = std::ptr::null_mut();
            let me = GetCurrentProcess();
            if DuplicateHandle(me, pi.hProcess, me, &mut wait, 0, 0, DUPLICATE_SAME_ACCESS) != 0 {
                let (wait_v, hpc_w) = (wait as isize, hpc.clone());
                let started = std::thread::Builder::new().name("pty-waiter".into()).stack_size(64 * 1024).spawn(move || {
                    WaitForSingleObject(wait_v as HANDLE, INFINITE);
                    CloseHandle(wait_v as HANDLE);
                    close_pc(&hpc_w);
                });
                if started.is_err() {
                    CloseHandle(wait);
                }
            }

            let (tx, rx) = channel();
            let out = out_read as isize;
            let hwnd_v = hwnd as isize;
            std::thread::Builder::new()
                .name("pty-reader".into())
                .stack_size(128 * 1024)
                .spawn(move || {
                    let mut buf = vec![0u8; 32 * 1024];
                    loop {
                        let mut n = 0u32;
                        let ok = ReadFile(out as HANDLE, buf.as_mut_ptr(), buf.len() as u32, &mut n, std::ptr::null_mut());
                        if ok == 0 || n == 0 {
                            break;
                        }
                        if tx.send(TermEvent::Data(buf[..n as usize].to_vec())).is_err() {
                            break;
                        }
                        if !pending.swap(true, Ordering::AcqRel) {
                            PostMessageW(hwnd_v as HWND, msg, 0, 0);
                        }
                    }
                    let _ = tx.send(TermEvent::Exited);
                    PostMessageW(hwnd_v as HWND, msg, 0, 0);
                    CloseHandle(out as HANDLE);
                })
                .map_err(|e| e.to_string())?;
            Ok((Pty { hpc, input: in_write, process: pi.hProcess, pid: pi.dwProcessId }, rx))
        }
    }

    pub fn write(&self, data: &[u8]) {
        let mut off = 0;
        while off < data.len() {
            let mut n = 0u32;
            let ok = unsafe { WriteFile(self.input, data[off..].as_ptr(), (data.len() - off) as u32, &mut n, std::ptr::null_mut()) };
            if ok == 0 || n == 0 {
                break;
            }
            off += n as usize;
        }
    }

    pub fn resize(&self, cols: u16, rows: u16) {
        let hpc = self.hpc.lock().unwrap_or_else(|e| e.into_inner());
        if *hpc != 0 {
            unsafe {
                ResizePseudoConsole(*hpc, COORD { X: cols.max(2) as i16, Y: rows.max(1) as i16 });
            }
        }
    }

    pub fn exit_code(&self) -> Option<u32> {
        let mut code = 0u32;
        unsafe {
            if GetExitCodeProcess(self.process, &mut code) != 0 && code != 259 {
                Some(code)
            } else {
                None
            }
        }
    }
}

impl Drop for Pty {
    fn drop(&mut self) {
        // ClosePseudoConsole may wait for the output pipe to drain; the reader
        // thread keeps draining, but do it off the UI thread to be safe.
        let (hpc, input, process) = (self.hpc.clone(), self.input as isize, self.process as isize);
        std::thread::spawn(move || unsafe {
            close_pc(&hpc);
            CloseHandle(input as HANDLE);
            let mut code = 0u32;
            if GetExitCodeProcess(process as HANDLE, &mut code) != 0 && code == 259 {
                TerminateProcess(process as HANDLE, 1);
            }
            CloseHandle(process as HANDLE);
        });
    }
}

/// Closes the pseudo console once, whichever of the process waiter and `Drop` comes first.
fn close_pc(hpc: &Mutex<HPCON>) {
    let mut h = hpc.lock().unwrap_or_else(|e| e.into_inner());
    if *h != 0 {
        unsafe { ClosePseudoConsole(*h) };
        *h = 0;
    }
}

// ------------------------------------------------------------------- shells

#[derive(Clone, Debug, PartialEq)]
pub struct Shell {
    pub name: String,
    pub cmd: String,
}

fn which(exe: &str) -> Option<std::path::PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).map(|d| d.join(exe)).find(|p| p.is_file())
}

/// Shells available on this machine, default first (like VS Code's profiles).
pub fn detect_shells() -> Vec<Shell> {
    let mut v = Vec::new();
    if let Some(p) = which("pwsh.exe") {
        v.push(Shell { name: "PowerShell 7".into(), cmd: format!("\"{}\" -NoLogo", p.display()) });
    }
    let sysroot = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    let ps = format!(r"{sysroot}\System32\WindowsPowerShell\v1.0\powershell.exe");
    if Path::new(&ps).is_file() {
        v.push(Shell { name: "PowerShell".into(), cmd: format!("\"{ps}\" -NoLogo") });
    }
    let comspec = std::env::var("ComSpec").unwrap_or_else(|_| format!(r"{sysroot}\System32\cmd.exe"));
    v.push(Shell { name: "Command Prompt".into(), cmd: format!("\"{comspec}\"") });
    // Git Bash next to git.exe (…\Git\cmd\git.exe -> …\Git\bin\bash.exe)
    // git.exe may live in Git\cmd, Git\bin or Git\mingw64\bin: walk up to the install root
    let mut bash = None;
    if let Some(git) = which("git.exe") {
        for dir in git.ancestors().skip(1).take(4) {
            let b = dir.join("bin").join("bash.exe");
            if b.is_file() && dir.join("git-bash.exe").is_file() || b.is_file() && dir.join("usr").is_dir() {
                bash = Some(b);
                break;
            }
        }
    }
    if bash.is_none() {
        for base in [std::env::var("ProgramFiles").ok(), std::env::var("LOCALAPPDATA").ok().map(|l| format!(r"{l}\Programs"))].into_iter().flatten() {
            let b = Path::new(&base).join("Git").join("bin").join("bash.exe");
            if b.is_file() {
                bash = Some(b);
                break;
            }
        }
    }
    if let Some(b) = bash {
        v.push(Shell { name: "Git Bash".into(), cmd: format!("\"{}\" --login -i", b.display()) });
    }
    if let Some(wsl) = which("wsl.exe") {
        v.push(Shell { name: "WSL".into(), cmd: format!("\"{}\"", wsl.display()) });
    }
    v
}

/// A coding agent CLI that runs as a terminal profile in an editor tab.
pub struct Agent {
    /// Profile name of its sessions.
    pub name: &'static str,
    /// Executable name without extension: `<exe>.exe`, or a `<exe>.cmd` launcher (npm's, or
    /// its own installer's).
    exe: &'static str,
    /// Where to install it from.
    pub url: &'static str,
    /// Its own install folder under %LOCALAPPDATA%, which this process's PATH may lack.
    local_dir: Option<&'static str>,
    /// How to install it.
    install: Install,
}

/// How an agent CLI is installed.
enum Install {
    /// With WinGet, by its package id.
    WinGet(&'static str),
    /// By a PowerShell command (its own install script).
    PowerShell(&'static str),
}

pub const CLAUDE: Agent = Agent { name: "Claude Code", exe: "claude", url: "https://claude.com/claude-code", local_dir: None, install: Install::WinGet("Anthropic.ClaudeCode") };
pub const CODEX: Agent = Agent { name: "Codex", exe: "codex", url: "https://github.com/openai/codex", local_dir: None, install: Install::WinGet("OpenAI.Codex") };
pub const CURSOR: Agent = Agent {
    name: "Cursor Agent",
    exe: "cursor-agent",
    url: "https://cursor.com/cli",
    local_dir: Some("cursor-agent"),
    install: Install::PowerShell("irm 'https://cursor.com/install?win32=true' | iex"),
};

/// Whether a terminal profile is a coding agent's session.
pub fn is_agent(name: &str) -> bool {
    [&CLAUDE, &CODEX, &CURSOR].iter().any(|a| a.name == name)
}

impl Agent {
    /// The CLI as a terminal profile, when it is installed: `<exe>.exe` on PATH, else where a
    /// native installer (%USERPROFILE%\.local\bin, or its own folder under %LOCALAPPDATA%) or
    /// WinGet (its Links folder) put it, which this process's PATH may lack when it was
    /// installed after DevDeck started; else a `<exe>.cmd` launcher in the same places or npm's.
    pub fn find(&self) -> Option<Shell> {
        let dir = |var: &str, sub: &[&str]| std::env::var_os(var).map(|v| sub.iter().fold(std::path::PathBuf::from(v), |p, s| p.join(s)));
        let known: Vec<std::path::PathBuf> = [
            dir("USERPROFILE", &[".local", "bin"]),
            self.local_dir.and_then(|d| dir("LOCALAPPDATA", &[d])),
            dir("LOCALAPPDATA", &["Microsoft", "WinGet", "Links"]),
        ]
        .into_iter()
        .flatten()
        .collect();
        let exe = format!("{}.exe", self.exe);
        let found = which(&exe).or_else(|| known.iter().map(|d| d.join(&exe)).find(|p| p.is_file()));
        if let Some(p) = found {
            return Some(Shell { name: self.name.into(), cmd: format!("\"{}\"", p.display()) });
        }
        let cmd = format!("{}.cmd", self.exe);
        let npm = dir("APPDATA", &["npm"]);
        let script = which(&cmd).or_else(|| known.iter().chain(npm.iter()).map(|d| d.join(&cmd)).find(|p| p.is_file()))?;
        // a batch file runs through cmd.exe; /s strips the outer quotes and keeps the quoted path
        let comspec = std::env::var("ComSpec").unwrap_or_else(|_| "cmd.exe".into());
        Some(Shell { name: self.name.into(), cmd: format!("\"{comspec}\" /d /s /c \"\"{}\"\"", script.display()) })
    }

    /// The files `find` looks for, for messages.
    pub fn exe_names(&self) -> String {
        format!("{0}.exe or {0}.cmd", self.exe)
    }

    /// The command that installs it: a WinGet command, or a PowerShell one.
    pub fn install_command(&self) -> String {
        match self.install {
            Install::WinGet(id) => format!("winget install -e --id {id}"),
            Install::PowerShell(c) => c.into(),
        }
    }

    /// What `install_command` runs in, for messages.
    pub fn install_tool(&self) -> &'static str {
        match self.install {
            Install::WinGet(_) => "WinGet",
            Install::PowerShell(_) => "PowerShell",
        }
    }

    /// A terminal profile that runs `install_command` (in cmd.exe, or in Windows PowerShell)
    /// and stays open afterwards, so its output (and any prompt) can be read.
    pub fn installer(&self) -> Shell {
        let cmd = match self.install {
            Install::WinGet(_) => {
                let comspec = std::env::var("ComSpec").unwrap_or_else(|_| "cmd.exe".into());
                format!("\"{comspec}\" /d /k {}", self.install_command())
            }
            Install::PowerShell(c) => format!("powershell.exe -NoLogo -NoProfile -NoExit -ExecutionPolicy Bypass -Command \"{c}\""),
        };
        Shell { name: format!("Install {}", self.name), cmd }
    }
}

// ================================================================ emulator

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Color {
    Default,
    Idx(u8),
    Rgb(u8, u8, u8),
}

pub const BOLD: u8 = 1;
pub const DIM: u8 = 2;
pub const UNDERLINE: u8 = 4;
pub const INVERSE: u8 = 8;
pub const ITALIC: u8 = 16;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Cell {
    pub ch: char,
    pub fg: Color,
    pub bg: Color,
    pub flags: u8,
    /// What else the cell carries, 0 for nothing, else 1 + an index in `Screen::extras`: the
    /// combining marks drawn on its char (`e` + U+0301) and its OSC 8 hyperlink. It fits in the
    /// cell's padding: a cell stays 16 bytes.
    pub mark: u16,
}

/// A cell's combining marks and hyperlink (`Cell::mark`); None is a free slot.
#[derive(Clone, PartialEq)]
struct Extra {
    marks: Box<str>,
    /// 0 for none, else 1 + its index in `Screen::links`.
    link: u16,
}

impl Default for Cell {
    fn default() -> Self {
        Cell { ch: ' ', fg: Color::Default, bg: Color::Default, flags: 0, mark: 0 }
    }
}

#[derive(Clone, Copy)]
struct Pen {
    fg: Color,
    bg: Color,
    flags: u8,
}

impl Default for Pen {
    fn default() -> Self {
        Pen { fg: Color::Default, bg: Color::Default, flags: 0 }
    }
}

enum State {
    Ground,
    Esc,
    /// ESC + intermediate byte(s); holds the first one (`(` designates G0).
    EscInter(char),
    Csi,
    Osc,
    OscEsc,
}

/// Cells a character takes, like wcwidth (and xterm.js, and conhost behind ConPTY): 0 for
/// nonspacing combining marks and format characters, 2 for East Asian Wide / Fullwidth (which
/// covers Emoji_Presentation since Unicode 9), else 1. Spacing marks (Devanagari's vowel signs
/// such as U+093E) take a cell, as they do there. The tables are sorted ranges, searched by
/// halves; scripts left out of ZERO only draw their marks a cell apart.
fn width(c: char) -> u8 {
    let c = c as u32;
    if c < 0x300 {
        return 1;
    }
    #[rustfmt::skip]
    const ZERO: &[(u32, u32)] = &[
        (0x0300, 0x036F), (0x0483, 0x0489), (0x0591, 0x05BD), (0x05BF, 0x05BF), (0x05C1, 0x05C2), (0x05C4, 0x05C5),
        (0x05C7, 0x05C7), (0x0610, 0x061A), (0x061C, 0x061C), (0x064B, 0x065F), (0x0670, 0x0670), (0x06D6, 0x06DC),
        (0x06DF, 0x06E4), (0x06E7, 0x06E8), (0x06EA, 0x06ED), (0x0900, 0x0902), (0x093A, 0x093A), (0x093C, 0x093C),
        (0x0941, 0x0948), (0x094D, 0x094D), (0x0951, 0x0957), (0x0962, 0x0963), (0x0981, 0x0981), (0x09BC, 0x09BC),
        (0x09C1, 0x09C4), (0x09CD, 0x09CD), (0x09E2, 0x09E3), (0x0E31, 0x0E31), (0x0E34, 0x0E3A), (0x0E47, 0x0E4E),
        (0x0EB1, 0x0EB1), (0x0EB4, 0x0EBC), (0x0EC8, 0x0ECE), (0x1160, 0x11FF), (0x1AB0, 0x1AFF), (0x1DC0, 0x1DFF),
        (0x200B, 0x200F), (0x202A, 0x202E), (0x2060, 0x2064), (0x20D0, 0x20FF), (0x3099, 0x309A), (0xFE00, 0xFE0F),
        (0xFE20, 0xFE2F), (0xFEFF, 0xFEFF), (0xE0001, 0xE0001), (0xE0020, 0xE007F), (0xE0100, 0xE01EF),
    ];
    #[rustfmt::skip]
    const WIDE: &[(u32, u32)] = &[
        (0x1100, 0x115F), (0x231A, 0x231B), (0x2329, 0x232A), (0x23E9, 0x23EC), (0x23F0, 0x23F0), (0x23F3, 0x23F3),
        (0x25FD, 0x25FE), (0x2614, 0x2615), (0x2648, 0x2653), (0x267F, 0x267F), (0x2693, 0x2693), (0x26A1, 0x26A1),
        (0x26AA, 0x26AB), (0x26BD, 0x26BE), (0x26C4, 0x26C5), (0x26CE, 0x26CE), (0x26D4, 0x26D4), (0x26EA, 0x26EA),
        (0x26F2, 0x26F3), (0x26F5, 0x26F5), (0x26FA, 0x26FA), (0x26FD, 0x26FD), (0x2705, 0x2705), (0x270A, 0x270B),
        (0x2728, 0x2728), (0x274C, 0x274C), (0x274E, 0x274E), (0x2753, 0x2755), (0x2757, 0x2757), (0x2795, 0x2797),
        (0x27B0, 0x27B0), (0x27BF, 0x27BF), (0x2B1B, 0x2B1C), (0x2B50, 0x2B50), (0x2B55, 0x2B55), (0x2E80, 0x303E),
        (0x3041, 0x3247), (0x3250, 0x4DBF), (0x4E00, 0xA4CF), (0xA960, 0xA97F), (0xAC00, 0xD7A3), (0xF900, 0xFAFF),
        (0xFE10, 0xFE19), (0xFE30, 0xFE6F), (0xFF00, 0xFF60), (0xFFE0, 0xFFE6), (0x16FE0, 0x16FE4), (0x16FF0, 0x16FF1),
        (0x17000, 0x18CD5), (0x18D00, 0x18D08), (0x1AFF0, 0x1B2FB), (0x1F004, 0x1F004), (0x1F0CF, 0x1F0CF), (0x1F18E, 0x1F18E),
        (0x1F191, 0x1F19A), (0x1F200, 0x1F202), (0x1F210, 0x1F23B), (0x1F240, 0x1F248), (0x1F250, 0x1F251), (0x1F260, 0x1F265),
        (0x1F300, 0x1F320), (0x1F32D, 0x1F335), (0x1F337, 0x1F37C), (0x1F37E, 0x1F393), (0x1F3A0, 0x1F3CA), (0x1F3CF, 0x1F3D3),
        (0x1F3E0, 0x1F3F0), (0x1F3F4, 0x1F3F4), (0x1F3F8, 0x1F43E), (0x1F440, 0x1F440), (0x1F442, 0x1F4FC), (0x1F4FF, 0x1F53D),
        (0x1F54B, 0x1F54E), (0x1F550, 0x1F567), (0x1F57A, 0x1F57A), (0x1F595, 0x1F596), (0x1F5A4, 0x1F5A4), (0x1F5FB, 0x1F64F),
        (0x1F680, 0x1F6C5), (0x1F6CC, 0x1F6CC), (0x1F6D0, 0x1F6D2), (0x1F6D5, 0x1F6D7), (0x1F6DC, 0x1F6DF), (0x1F6EB, 0x1F6EC),
        (0x1F6F4, 0x1F6FC), (0x1F7E0, 0x1F7EB), (0x1F7F0, 0x1F7F0), (0x1F90C, 0x1F93A), (0x1F93C, 0x1F945), (0x1F947, 0x1F9FF),
        (0x1FA70, 0x1FAFF), (0x20000, 0x2FFFD), (0x30000, 0x3FFFD),
    ];
    let has = |t: &[(u32, u32)]| t.binary_search_by(|&(a, b)| if b < c { std::cmp::Ordering::Less } else if a > c { std::cmp::Ordering::Greater } else { std::cmp::Ordering::Equal }).is_ok();
    if has(ZERO) {
        0
    } else if has(WIDE) {
        2
    } else {
        1
    }
}

/// Most combining marks kept on one cell; more (Zalgo text) are dropped.
const MAX_MARKS: usize = 8;
/// Most distinct (marks, hyperlink) pairs a screen keeps (`Screen::extras`), and most distinct
/// hyperlinks (`Screen::links`) and their total size: once full, the entries no cell uses any
/// more are freed, and a new one that still doesn't fit is dropped, so output can't grow the
/// tables without bound.
const MAX_EXTRAS: usize = 4096;
const MAX_LINKS: usize = 1024;
const MAX_LINK_BYTES: usize = 256 * 1024;

/// VT100 DEC Special Graphics for '`'..='~' (line drawing, selected with ESC ( 0).
const DEC_GRAPHICS: [char; 31] = [
    '\u{25C6}', '\u{2592}', '\u{2409}', '\u{240C}', '\u{240D}', '\u{240A}', '\u{B0}', '\u{B1}', '\u{2424}', '\u{240B}', '\u{2518}', '\u{2510}', '\u{250C}', '\u{2514}', '\u{253C}', '\u{23BA}',
    '\u{23BB}', '\u{2500}', '\u{23BC}', '\u{23BD}', '\u{251C}', '\u{2524}', '\u{2534}', '\u{252C}', '\u{2502}', '\u{2264}', '\u{2265}', '\u{3C0}', '\u{2260}', '\u{A3}', '\u{B7}',
];

/// A row of cells. It derefs to its cells, so it indexes and resizes like the `Vec` it wraps.
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    cells: Vec<Cell>,
    /// The text goes on in the next line: the terminal wrapped it there at the last column (the
    /// program didn't end the line), so copying and link detection join the two, like VS Code.
    pub wrapped: bool,
}

impl Line {
    pub fn new(cols: usize, cell: Cell) -> Line {
        Line { cells: vec![cell; cols], wrapped: false }
    }
}

impl std::ops::Deref for Line {
    type Target = Vec<Cell>;
    fn deref(&self) -> &Vec<Cell> {
        &self.cells
    }
}

impl std::ops::DerefMut for Line {
    fn deref_mut(&mut self) -> &mut Vec<Cell> {
        &mut self.cells
    }
}

/// A selection in a terminal: two (line, column) ends in the scrollback + screen lines.
pub type Span = ((usize, usize), (usize, usize));

/// See `Screen::history_mark`.
#[derive(Clone, Copy)]
pub struct HistoryMark {
    scrolled: u64,
    trimmed: u64,
    len: usize,
    alt: bool,
}

/// Shrinks a screen's `lines` to `rows`: the lines below the cursor row `cy` go first (like
/// conhost, which keeps the viewport top), then the top lines, returned for the history, so the
/// cursor stays visible.
fn shrink_rows(lines: &mut Vec<Line>, cy: &mut usize, rows: usize) -> Vec<Line> {
    let mut top = Vec::new();
    while lines.len() > rows {
        if lines.len() > *cy + 1 {
            lines.pop();
        } else {
            top.push(lines.remove(0));
            *cy -= 1;
        }
    }
    top
}

pub struct Screen {
    pub cols: usize,
    pub rows: usize,
    pub lines: Vec<Line>,
    alt_saved: Option<(Vec<Line>, (usize, usize))>,
    pub scrollback: VecDeque<Line>,
    pub max_scrollback: usize,
    pub cx: usize,
    pub cy: usize,
    wrap_pending: bool,
    pen: Pen,
    /// DECSC state: cursor, pen and pending wrap.
    saved: (usize, usize, Pen, bool),
    /// G0 is DEC Special Graphics (ESC ( 0): box drawing in place of '`'..='~'.
    g0_graphics: bool,
    top: usize,
    bottom: usize,
    pub cursor_visible: bool,
    pub app_cursor: bool,
    pub bracketed_paste: bool,
    autowrap: bool,
    state: State,
    params: String,
    /// The CSI parameters outgrew `params`: the sequence is ignored rather than cut short
    /// (a cut could split a number).
    params_overflow: bool,
    osc: String,
    /// The string in progress is a DCS/SOS/PM/APC: consumed, never acted on.
    osc_skip: bool,
    /// The OSC string outgrew `osc`: a hyperlink or folder cut short is ignored.
    osc_cut: bool,
    utf8: Vec<u8>,
    pub title: String,
    /// Responses the emulator must send back to the application (e.g. DSR).
    pub replies: Vec<u8>,
    /// Incremented whenever lines are pushed to scrollback (used to keep selections stable).
    pub scrolled_total: u64,
    /// Incremented per line dropped from the front of the scrollback, which shifts every
    /// absolute line index down (selections follow it).
    pub trimmed: u64,
    /// The distinct (combining marks, hyperlink) pairs on cells (`Cell::mark`): few in
    /// practice, capped at `MAX_EXTRAS`; None is a slot freed by `collect_extras`.
    extras: Vec<Option<Extra>>,
    /// The distinct OSC 8 hyperlink URIs of `extras`; None is a freed slot.
    links: Vec<Option<Box<str>>>,
    /// The OSC 8 hyperlink new chars get (1 + its index in `links`, 0 for none), and the
    /// `extras` entry that carries it with no marks.
    pen_link: u16,
    pen_extra: u16,
    /// Inserts that may fail before the tables are collected again, after a collection that
    /// freed little (output full of distinct links must not scan the history on every one).
    collect_wait: u32,
    /// The shell's current folder, as it reports it (OSC 7, OSC 633 ; P ; Cwd=, OSC 9 ; 9):
    /// relative links in the terminal are resolved from it.
    pub cwd: Option<std::path::PathBuf>,
    /// Mouse tracking an application turned on (DECSET 9 / 1000 / 1002 / 1003, 0 when off)
    /// and the encoding of its reports (1005 / 1006 / 1015, 0 for the X10 bytes).
    pub mouse: u16,
    pub mouse_enc: u16,
    /// Incremented by every change of the text (output, resize), so the find widget knows when
    /// to search again.
    pub version: u64,
}

impl Screen {
    pub fn new(cols: usize, rows: usize) -> Screen {
        let cols = cols.max(2);
        let rows = rows.max(1);
        Screen {
            cols,
            rows,
            lines: vec![Line::new(cols, Cell::default()); rows],
            alt_saved: None,
            scrollback: VecDeque::new(),
            max_scrollback: 3000,
            cx: 0,
            cy: 0,
            wrap_pending: false,
            pen: Pen::default(),
            saved: (0, 0, Pen::default(), false),
            g0_graphics: false,
            top: 0,
            bottom: rows - 1,
            cursor_visible: true,
            app_cursor: false,
            bracketed_paste: false,
            autowrap: true,
            state: State::Ground,
            params: String::new(),
            params_overflow: false,
            osc: String::new(),
            osc_skip: false,
            osc_cut: false,
            utf8: Vec::new(),
            title: String::new(),
            replies: Vec::new(),
            scrolled_total: 0,
            trimmed: 0,
            extras: Vec::new(),
            links: Vec::new(),
            pen_link: 0,
            pen_extra: 0,
            collect_wait: 0,
            cwd: None,
            mouse: 0,
            mouse_enc: 0,
            version: 0,
        }
    }

    pub fn in_alt_screen(&self) -> bool {
        self.alt_saved.is_some()
    }

    /// Erasing, inserting or deleting cells can split a wide char from its spacer cell:
    /// blank a wide char without its spacer and a spacer without its wide char.
    fn fix_wide_pairs(&mut self) {
        let line = &mut self.lines[self.cy];
        for i in 0..line.len() {
            let lost = match line[i].ch {
                '\0' => i == 0 || width(line[i - 1].ch) != 2,
                c => width(c) == 2 && line.get(i + 1).is_none_or(|n| n.ch != '\0'),
            };
            if lost {
                line[i].ch = ' ';
                line[i].mark = 0;
            }
        }
    }

    fn blank(&self) -> Cell {
        Cell { ch: ' ', fg: Color::Default, bg: self.pen.bg, flags: 0, mark: 0 }
    }

    pub fn resize(&mut self, cols: usize, rows: usize) {
        let cols = cols.max(2);
        let rows = rows.max(1);
        if cols == self.cols && rows == self.rows {
            return;
        }
        self.version += 1;
        // a line wrapped at the old width doesn't end at the new last column (ConPTY reflows and
        // repaints the screen, wrapping it again where it now wraps); the history keeps its own
        let rewrap = cols != self.cols;
        for l in self.lines.iter_mut() {
            l.resize(cols, Cell::default());
            l.wrapped &= !rewrap;
        }
        // (on the alt screen its top lines are dropped: push_scrollback ignores them)
        for l in shrink_rows(&mut self.lines, &mut self.cy, rows) {
            self.push_scrollback(l);
        }
        while self.lines.len() < rows {
            self.lines.push(Line::new(cols, Cell::default()));
        }
        self.cols = cols;
        self.rows = rows;
        self.top = 0;
        self.bottom = rows - 1;
        self.cx = self.cx.min(cols - 1);
        self.cy = self.cy.min(rows - 1);
        self.wrap_pending = false;
        // the main screen saved behind the alt screen shrinks the same way, around its saved
        // cursor row, so its top lines go to the history instead of being cut from the bottom
        // (taken out meanwhile: push_scrollback ignores lines while the alt screen is on)
        if let Some((mut saved, (sx, mut sy))) = self.alt_saved.take() {
            for l in saved.iter_mut() {
                l.resize(cols, Cell::default());
                l.wrapped &= !rewrap;
            }
            for l in shrink_rows(&mut saved, &mut sy, rows) {
                self.push_scrollback(l);
            }
            saved.resize(rows, Line::new(cols, Cell::default()));
            self.alt_saved = Some((saved, (sx, sy)));
        }
    }

    /// The history counters and length, taken before something that may push lines into the
    /// history (output, a resize) and handed to `follow_history` after it.
    pub fn history_mark(&self) -> HistoryMark {
        HistoryMark { scrolled: self.scrolled_total, trimmed: self.trimmed, len: self.scrollback.len(), alt: self.in_alt_screen() }
    }

    /// Keeps a history view (`scroll` lines up, 0 = following the output) and a selection of
    /// absolute (line, col) positions on the same text after lines were pushed into the history
    /// or dropped from the front of a full one since `mark` was taken.
    pub fn follow_history(&self, mark: HistoryMark, scroll: &mut usize, sel: &mut Option<Span>) {
        let added = (self.scrolled_total - mark.scrolled) as usize;
        let dropped = (self.trimmed - mark.trimmed) as usize;
        // keep the viewport stable when scrolled up into history
        if *scroll > 0 {
            *scroll += added;
        }
        *scroll = (*scroll).min(self.scrollback.len());
        if added == 0 && dropped == 0 {
            return;
        }
        // pushed lines keep their absolute index, dropped ones shift every index down; on the
        // alt screen the history grew under the screen (a resize moves the saved main screen's
        // top lines there) and the full-screen app redraws it: a selection on it is dropped
        let alt = mark.alt && self.in_alt_screen();
        let shift = |(l, c): (usize, usize)| (l >= dropped && !(alt && l >= mark.len)).then(|| (l - dropped, c));
        *sel = sel.and_then(|(a, b)| Some((shift(a)?, shift(b)?)));
    }

    fn push_scrollback(&mut self, mut l: Line) {
        if self.alt_saved.is_some() {
            return;
        }
        // store history lines without their blank tail (most lines are short); a wrapped line
        // keeps it, since the next line goes on after its last column (`a ` + `b` is `a b`)
        if !l.wrapped {
            let keep = l.iter().rposition(|c| *c != Cell::default()).map(|i| i + 1).unwrap_or(0);
            l.truncate(keep);
        }
        l.shrink_to_fit();
        self.scrollback.push_back(l);
        self.scrolled_total += 1;
        while self.scrollback.len() > self.max_scrollback {
            self.scrollback.pop_front();
            self.trimmed += 1;
        }
    }

    // counts are clamped to the region: more would only blank it again (CSI 99999999 S)
    fn scroll_up(&mut self, n: usize) {
        // the line above a region that scrolls no longer goes on in the region's top line (the
        // screen's top line goes to the history, still joined to the line after it)
        if self.top > 0 {
            self.unwrap_above(self.top);
        }
        for _ in 0..n.min(self.bottom - self.top + 1) {
            let removed = self.lines.remove(self.top);
            if self.top == 0 {
                self.push_scrollback(removed);
            }
            let b = self.blank();
            self.lines.insert(self.bottom, Line::new(self.cols, b));
        }
    }

    fn scroll_down(&mut self, n: usize) {
        self.unwrap_above(self.top);
        for _ in 0..n.min(self.bottom - self.top + 1) {
            self.lines.remove(self.bottom);
            let b = self.blank();
            self.lines.insert(self.top, Line::new(self.cols, b));
        }
        // the region's last line went on in a line that scrolled out
        self.lines[self.bottom].wrapped = false;
    }

    /// Line `y` of the screen no longer goes on from the line above it (it was erased from its
    /// start, or lines were inserted or deleted there): that line is no longer wrapped. Above the
    /// main screen's top line is the history's last line; above the alt screen's, nothing.
    fn unwrap_above(&mut self, y: usize) {
        if y > 0 {
            self.lines[y - 1].wrapped = false;
        } else if self.alt_saved.is_none() {
            if let Some(l) = self.scrollback.back_mut() {
                l.wrapped = false;
            }
        }
    }

    /// The deferred wrap at the last column: the cursor goes to the start of the next line,
    /// which the line it leaves goes on in (unless the cursor is below the scroll region, at
    /// the screen's last line, where it stays on the same line).
    fn wrap_line(&mut self) {
        if self.cy == self.bottom || self.cy + 1 < self.rows {
            self.lines[self.cy].wrapped = true;
        }
        self.cx = 0;
        self.line_feed();
    }

    /// A zero-width char: a combining mark (`e` + U+0301), a joiner or a variation selector. It
    /// goes with the char before the cursor (the one just written while a wrap is pending),
    /// drawn and copied with it; with none before it on the line, it is dropped.
    fn combine(&mut self, ch: char) {
        let mut x = if self.wrap_pending {
            self.cx
        } else if self.cx > 0 {
            self.cx - 1
        } else {
            return;
        };
        let line = &self.lines[self.cy];
        if line[x].ch == '\0' && x > 0 {
            x -= 1;
        }
        let mut seq = self.mark(&line[x]).to_string();
        if seq.chars().count() >= MAX_MARKS {
            return;
        }
        seq.push(ch);
        let link = self.extra(&line[x]).map_or(0, |e| e.link);
        if let Some(id) = self.extra_id(Extra { marks: seq.into_boxed_str(), link }) {
            self.lines[self.cy][x].mark = id;
        }
    }

    fn extra(&self, c: &Cell) -> Option<&Extra> {
        self.extras.get((c.mark as usize).checked_sub(1)?)?.as_ref()
    }

    /// The combining marks drawn on cell `c` ("" for none).
    pub fn mark(&self, c: &Cell) -> &str {
        self.extra(c).map_or("", |e| &e.marks)
    }

    /// Whether cell `c` has combining marks.
    pub fn has_marks(&self, c: &Cell) -> bool {
        !self.mark(c).is_empty()
    }

    /// The OSC 8 hyperlink of cell `c`, if it has one.
    pub fn link(&self, c: &Cell) -> Option<&str> {
        let l = self.extra(c)?.link;
        self.links.get((l as usize).checked_sub(1)?)?.as_deref()
    }

    /// The `Cell::mark` of `e`: its entry in `extras`, added when it is new (in a free slot,
    /// after freeing the unused ones when the table is full); None when it doesn't fit.
    fn extra_id(&mut self, e: Extra) -> Option<u16> {
        if e.marks.is_empty() && e.link == 0 {
            return Some(0);
        }
        if let Some(i) = self.extras.iter().position(|x| x.as_ref() == Some(&e)) {
            return Some(i as u16 + 1);
        }
        let slot = |s: &Self| s.extras.iter().position(Option::is_none).or((s.extras.len() < MAX_EXTRAS).then_some(s.extras.len()));
        let i = match slot(self) {
            Some(i) => i,
            None => {
                self.collect_extras();
                slot(self)?
            }
        };
        if i == self.extras.len() {
            self.extras.push(Some(e));
        } else {
            self.extras[i] = Some(e);
        }
        Some(i as u16 + 1)
    }

    /// Frees the `extras` and `links` entries no cell (nor the pen) uses any more: lines that
    /// left the history, or were overwritten, took them with them. It scans every cell, so after
    /// a collection that freed little the next ones wait for a number of failed inserts.
    fn collect_extras(&mut self) {
        if self.collect_wait > 0 {
            self.collect_wait -= 1;
            return;
        }
        let mut used = vec![false; self.extras.len() + 1];
        let saved = self.alt_saved.iter().flat_map(|s| s.0.iter());
        for l in self.scrollback.iter().chain(self.lines.iter()).chain(saved) {
            for c in l.iter() {
                used[c.mark as usize] = true;
            }
        }
        used[self.pen_extra as usize] = true;
        let mut links = vec![false; self.links.len() + 1];
        links[self.pen_link as usize] = true;
        for (i, e) in self.extras.iter_mut().enumerate() {
            match e {
                Some(x) if used[i + 1] => links[x.link as usize] = true,
                _ => *e = None,
            }
        }
        for (i, l) in self.links.iter_mut().enumerate() {
            if !links[i + 1] {
                *l = None;
            }
        }
        let extras = self.extras.iter().flatten().count();
        let (links, bytes) = self.links.iter().flatten().fold((0, 0), |(n, b), l| (n + 1, b + l.len()));
        if extras > MAX_EXTRAS * 15 / 16 || links > MAX_LINKS * 15 / 16 || bytes > MAX_LINK_BYTES * 15 / 16 {
            self.collect_wait = 256;
        }
    }

    /// OSC 8: the hyperlink of the chars written next (an empty URI ends it). A link that
    /// doesn't fit in the tables is dropped: its text is still written, without the link.
    fn set_link(&mut self, uri: &str) {
        (self.pen_link, self.pen_extra) = (0, 0);
        if uri.is_empty() {
            return;
        }
        let id = match self.links.iter().position(|l| l.as_deref() == Some(uri)) {
            Some(i) => i,
            None => {
                let fits = |s: &Self| s.links.iter().flatten().map(|l| l.len()).sum::<usize>() + uri.len() <= MAX_LINK_BYTES;
                let slot = |s: &Self| s.links.iter().position(Option::is_none).or((s.links.len() < MAX_LINKS).then_some(s.links.len()));
                let mut i = slot(self);
                if i.is_none() || !fits(self) {
                    self.collect_extras();
                    i = slot(self).filter(|_| fits(self));
                }
                let i = match i {
                    Some(i) => i,
                    None => return,
                };
                if i == self.links.len() {
                    self.links.push(Some(uri.into()));
                } else {
                    self.links[i] = Some(uri.into());
                }
                i
            }
        };
        self.pen_link = id as u16 + 1;
        match self.extra_id(Extra { marks: "".into(), link: self.pen_link }) {
            Some(e) => self.pen_extra = e,
            None => self.pen_link = 0,
        }
    }

    fn line_feed(&mut self) {
        if self.cy == self.bottom {
            self.scroll_up(1);
        } else if self.cy + 1 < self.rows {
            self.cy += 1;
        }
    }

    fn put(&mut self, ch: char) {
        let w = width(ch) as usize;
        if w == 0 {
            self.combine(ch);
            return;
        }
        let ch = if self.g0_graphics && ('`'..='~').contains(&ch) { DEC_GRAPHICS[ch as usize - 0x60] } else { ch };
        if self.wrap_pending {
            self.wrap_pending = false;
            if self.autowrap {
                self.wrap_line();
            }
        }
        // a wide char that does not fit in the last column goes to the next line
        if w == 2 && self.cx + 1 >= self.cols {
            if self.autowrap {
                // the last cell is left empty, a '\0' like a wide char's spacer, so the wrapped
                // line copies without a space there (xterm.js leaves a null cell)
                let (x, pad) = (self.cx, Cell { ch: '\0', ..self.blank() });
                if self.lines[self.cy][x].ch != '\0' {
                    self.lines[self.cy][x] = pad;
                }
                self.wrap_line();
            } else {
                self.cx = self.cols - 2;
            }
        }
        let cell = Cell { ch, fg: self.pen.fg, bg: self.pen.bg, flags: self.pen.flags, mark: self.pen_extra };
        let (cx, line) = (self.cx, &mut self.lines[self.cy]);
        // overwriting half of a wide char blanks its other half
        if line[cx].ch == '\0' && cx > 0 && width(line[cx - 1].ch) == 2 {
            line[cx - 1].ch = ' ';
            line[cx - 1].mark = 0;
        }
        if line.get(cx + w).is_some_and(|c| c.ch == '\0') {
            line[cx + w].ch = ' ';
        }
        line[cx] = cell;
        if w == 2 {
            // spacer cell: drawn by the glyph before it, skipped when copying
            line[cx + 1] = Cell { ch: '\0', ..cell };
        }
        if cx + w >= self.cols {
            self.cx = self.cols - 1;
            self.wrap_pending = true;
        } else {
            self.cx += w;
        }
    }

    pub fn feed(&mut self, data: &[u8]) {
        self.version += 1;
        // UTF-8 decode (keeping incomplete sequences between reads)
        let mut bytes = std::mem::take(&mut self.utf8);
        bytes.extend_from_slice(data);
        let mut i = 0;
        while i < bytes.len() {
            let b = bytes[i];
            let len = if b < 0x80 {
                1
            } else if b >> 5 == 0b110 {
                2
            } else if b >> 4 == 0b1110 {
                3
            } else if b >> 3 == 0b11110 {
                4
            } else {
                i += 1;
                continue;
            };
            // a lead byte without its continuation bytes is one bad character: what follows
            // (ASCII, an ESC sequence) is still read
            if (1..len.min(bytes.len() - i)).any(|k| bytes[i + k] & 0xC0 != 0x80) {
                i += 1;
                self.handle('\u{FFFD}');
                continue;
            }
            if i + len > bytes.len() {
                self.utf8 = bytes[i..].to_vec();
                break;
            }
            let ch = std::str::from_utf8(&bytes[i..i + len]).ok().and_then(|s| s.chars().next()).unwrap_or('\u{FFFD}');
            i += len;
            self.handle(ch);
        }
    }

    fn handle(&mut self, ch: char) {
        match self.state {
            State::Ground => match ch {
                '\x1b' => self.state = State::Esc,
                '\r' => {
                    self.cx = 0;
                    self.wrap_pending = false;
                }
                '\n' | '\x0b' | '\x0c' => {
                    self.wrap_pending = false;
                    self.line_feed();
                }
                '\x08' => {
                    self.wrap_pending = false;
                    self.cx = self.cx.saturating_sub(1);
                }
                '\t' => {
                    let next = ((self.cx / 8) + 1) * 8;
                    self.cx = next.min(self.cols - 1);
                }
                '\x07' | '\0' | '\x0e' | '\x0f' => {}
                c if (c as u32) < 0x20 || c == '\x7f' => {}
                c => self.put(c),
            },
            // controls inside an escape sequence (like xterm): ESC starts it over, CAN / SUB
            // cancel it, the others (CR, LF, BS ...) run as usual and the sequence goes on
            State::Esc | State::EscInter(_) if (ch as u32) < 0x20 => {
                if ch == '\x1b' {
                    self.state = State::Esc;
                } else if ch == '\x18' || ch == '\x1a' {
                    self.state = State::Ground;
                } else {
                    let state = std::mem::replace(&mut self.state, State::Ground);
                    self.handle(ch);
                    self.state = state;
                }
            }
            State::Esc => {
                self.state = State::Ground;
                match ch {
                    '[' => {
                        self.params.clear();
                        self.params_overflow = false;
                        self.state = State::Csi;
                    }
                    // OSC, and DCS/SOS/PM/APC strings that are consumed without effect
                    ']' | 'P' | 'X' | '^' | '_' => {
                        self.osc.clear();
                        self.osc_skip = ch != ']';
                        self.osc_cut = false;
                        self.state = State::Osc;
                    }
                    '7' => self.save_cursor(),
                    '8' => self.restore_cursor(),
                    'M' => {
                        self.wrap_pending = false;
                        if self.cy == self.top {
                            self.scroll_down(1);
                        } else {
                            self.cy = self.cy.saturating_sub(1);
                        }
                    }
                    'D' => {
                        self.wrap_pending = false;
                        self.line_feed();
                    }
                    'E' => {
                        self.wrap_pending = false;
                        self.cx = 0;
                        self.line_feed();
                    }
                    'c' => {
                        let (c, r) = (self.cols, self.rows);
                        let sb = std::mem::take(&mut self.scrollback);
                        let (extras, links) = (std::mem::take(&mut self.extras), std::mem::take(&mut self.links));
                        let (scrolled, trimmed, version, cwd) = (self.scrolled_total, self.trimmed, self.version, self.cwd.take());
                        // (mouse tracking and the hyperlink are reset with the rest)
                        *self = Screen::new(c, r);
                        self.scrollback = sb;
                        // the history's cells still point into them
                        (self.extras, self.links) = (extras, links);
                        // counters only grow: the UI diffs them; the shell is still where it was
                        (self.scrolled_total, self.trimmed, self.version, self.cwd) = (scrolled, trimmed, version, cwd);
                    }
                    ' '..='/' => self.state = State::EscInter(ch),
                    _ => {}
                }
            }
            State::EscInter(i) => {
                // more intermediates may follow; the next other char ends the sequence
                if !(' '..='/').contains(&ch) {
                    self.state = State::Ground;
                    if i == '(' {
                        self.g0_graphics = ch == '0';
                    }
                }
            }
            State::Csi => {
                // controls inside a sequence: ESC starts a new one, CAN / SUB cancel it, the
                // others (CR, LF, BS ...) run as usual and the sequence goes on
                if ch == '\x1b' {
                    self.state = State::Esc;
                } else if ch == '\x18' || ch == '\x1a' {
                    self.state = State::Ground;
                } else if (ch as u32) < 0x20 {
                    self.state = State::Ground;
                    self.handle(ch);
                    self.state = State::Csi;
                } else if ('\x40'..='\x7e').contains(&ch) {
                    let params = std::mem::take(&mut self.params);
                    self.state = State::Ground;
                    if !std::mem::take(&mut self.params_overflow) {
                        self.csi(&params, ch);
                    }
                } else if self.params.len() < 256 {
                    self.params.push(ch);
                } else {
                    self.params_overflow = true;
                }
            }
            State::Osc => match ch {
                '\x07' => {
                    self.osc_done();
                    self.state = State::Ground;
                }
                '\x1b' => self.state = State::OscEsc,
                c => {
                    if self.osc.len() >= 2048 {
                        self.osc_cut = true;
                    } else if !self.osc_skip {
                        self.osc.push(c)
                    }
                }
            },
            State::OscEsc => {
                self.osc_done();
                self.state = State::Ground;
                // an ESC that is not ST ends the string and starts a new sequence
                if ch != '\\' {
                    self.state = State::Esc;
                    self.handle(ch);
                }
            }
        }
    }

    fn save_cursor(&mut self) {
        self.saved = (self.cx, self.cy, self.pen, self.wrap_pending);
    }

    fn restore_cursor(&mut self) {
        self.cx = self.saved.0.min(self.cols - 1);
        self.cy = self.saved.1.min(self.rows - 1);
        self.pen = self.saved.2;
        // a pending wrap only makes sense in the last column (the grid may have been resized)
        self.wrap_pending = self.saved.3 && self.cx + 1 == self.cols;
    }

    fn osc_done(&mut self) {
        let osc = std::mem::take(&mut self.osc);
        if std::mem::take(&mut self.osc_skip) {
            return;
        }
        let Some((code, text)) = osc.split_once(';') else { return };
        if code == "0" || code == "2" {
            self.title = text.chars().take(200).collect();
        } else if self.osc_cut {
            // a hyperlink or folder cut short would be a wrong one
        } else if code == "8" {
            // OSC 8 ; params ; URI (the URI may hold ';' itself)
            let uri = text.split_once(';').map_or("", |(_, u)| u);
            self.set_link(uri);
        } else if let Some(dir) = osc_cwd(&osc) {
            self.cwd = Some(dir);
        }
    }

    fn csi(&mut self, raw: &str, f: char) {
        let prefix = raw.chars().next().filter(|c| "<=>?".contains(*c));
        // a prefix or intermediate bytes make it another command sharing the final byte (vim's
        // CSI >4;2m, kitty's CSI >1u / CSI <u, DECSCUSR CSI n SP q...); of those only DEC modes,
        // selective erase (same as erase here) and DECDSR are supported
        let intermediate = raw.bytes().any(|b| (0x20..=0x2F).contains(&b));
        if intermediate || prefix.is_some_and(|c| c != '?' || !"hlJKn".contains(f)) {
            return;
        }
        let body: String = raw.chars().filter(|c| c.is_ascii_digit() || *c == ';' || *c == ':').collect();
        let num = |s: &str| s.parse().unwrap_or(0).min(0xFFFF);
        let ps: Vec<usize> = if body.is_empty() {
            vec![]
        } else if f == 'm' && body.contains(':') {
            // SGR sub-parameters: 4:N is an underline style (4:0 = none), 38:2::R:G:B /
            // 38:5:N a colour; spelled out the way the ';' forms are
            let mut v = Vec::new();
            for g in body.split(';') {
                let s: Vec<usize> = g.split(':').map(num).collect();
                match s.as_slice() {
                    [4, n, ..] => v.push(if *n == 0 { 24 } else { 4 }),
                    [c @ (38 | 48 | 58), 2, rest @ ..] if rest.len() >= 3 => v.extend([*c, 2].iter().chain(&rest[rest.len() - 3..])),
                    [c @ (38 | 48 | 58), 5, n, ..] => v.extend([*c, 5, *n]),
                    _ => v.push(s[0]),
                }
            }
            v
        } else {
            body.split(';').map(|p| num(p.split(':').next().unwrap_or(""))).collect()
        };
        let p = |i: usize, d: usize| -> usize { ps.get(i).copied().filter(|&v| v != 0).unwrap_or(d) };
        // only commands that move the cursor or edit the grid cancel a pending wrap
        if !"hlncqptms".contains(f) {
            self.wrap_pending = false;
        }
        match f {
            'A' => self.cy = self.cy.saturating_sub(p(0, 1)).max(if self.cy >= self.top { self.top } else { 0 }),
            'B' | 'e' => self.cy = (self.cy + p(0, 1)).min(if self.cy <= self.bottom { self.bottom } else { self.rows - 1 }),
            'C' | 'a' => self.cx = (self.cx + p(0, 1)).min(self.cols - 1),
            'D' => self.cx = self.cx.saturating_sub(p(0, 1)),
            'E' => {
                self.cy = (self.cy + p(0, 1)).min(self.rows - 1);
                self.cx = 0;
            }
            'F' => {
                self.cy = self.cy.saturating_sub(p(0, 1));
                self.cx = 0;
            }
            'G' | '`' => self.cx = (p(0, 1) - 1).min(self.cols - 1),
            'd' => self.cy = (p(0, 1) - 1).min(self.rows - 1),
            'H' | 'f' => {
                self.cy = (p(0, 1) - 1).min(self.rows - 1);
                self.cx = (p(1, 1) - 1).min(self.cols - 1);
            }
            'J' => {
                let b = self.blank();
                // erased lines no longer go on in the next one, nor from the one above
                match ps.first().copied().unwrap_or(0) {
                    0 => {
                        if self.cx == 0 {
                            self.unwrap_above(self.cy);
                        }
                        for c in self.cx..self.cols {
                            self.lines[self.cy][c] = b;
                        }
                        self.lines[self.cy].wrapped = false;
                        for r in self.cy + 1..self.rows {
                            self.lines[r] = Line::new(self.cols, b);
                        }
                    }
                    1 => {
                        self.unwrap_above(0);
                        for r in 0..self.cy {
                            self.lines[r] = Line::new(self.cols, b);
                        }
                        for c in 0..=self.cx.min(self.cols - 1) {
                            self.lines[self.cy][c] = b;
                        }
                    }
                    2 => {
                        self.unwrap_above(0);
                        for r in 0..self.rows {
                            self.lines[r] = Line::new(self.cols, b);
                        }
                    }
                    3 => {
                        self.trimmed += self.scrollback.len() as u64;
                        self.scrollback.clear();
                    }
                    _ => {}
                }
                // an erase that splits a wide character leaves no half of it behind
                self.fix_wide_pairs();
            }
            'K' => {
                let b = self.blank();
                let (s, e) = match ps.first().copied().unwrap_or(0) {
                    0 => (self.cx, self.cols),
                    1 => (0, self.cx + 1),
                    _ => (0, self.cols),
                };
                // like xterm.js, a line erased from its start to its end (a shell redrawing its
                // prompt) no longer goes on from the line above
                if s == 0 && e >= self.cols {
                    self.unwrap_above(self.cy);
                }
                for c in s..e.min(self.cols) {
                    self.lines[self.cy][c] = b;
                }
                self.fix_wide_pairs();
            }
            'X' => {
                let b = self.blank();
                let n = p(0, 1);
                for c in self.cx..(self.cx + n).min(self.cols) {
                    self.lines[self.cy][c] = b;
                }
                self.fix_wide_pairs();
            }
            'P' => {
                let n = p(0, 1).min(self.cols - self.cx);
                let b = self.blank();
                let line = &mut self.lines[self.cy];
                line.drain(self.cx..self.cx + n);
                line.extend(std::iter::repeat(b).take(n));
                self.fix_wide_pairs();
            }
            '@' => {
                let n = p(0, 1).min(self.cols - self.cx);
                let b = self.blank();
                let cols = self.cols;
                let line = &mut self.lines[self.cy];
                for _ in 0..n {
                    line.insert(self.cx, b);
                }
                line.truncate(cols);
                self.fix_wide_pairs();
            }
            'L' => {
                if self.cy >= self.top && self.cy <= self.bottom {
                    let n = p(0, 1).min(self.bottom - self.cy + 1);
                    self.cx = 0;
                    self.unwrap_above(self.cy);
                    for _ in 0..n {
                        self.lines.remove(self.bottom);
                        let b = self.blank();
                        self.lines.insert(self.cy, Line::new(self.cols, b));
                    }
                    // the region's last line went on in a line pushed out of it
                    self.lines[self.bottom].wrapped = false;
                }
            }
            'M' => {
                if self.cy >= self.top && self.cy <= self.bottom {
                    let n = p(0, 1).min(self.bottom - self.cy + 1);
                    self.cx = 0;
                    self.unwrap_above(self.cy);
                    for _ in 0..n {
                        self.lines.remove(self.cy);
                        let b = self.blank();
                        self.lines.insert(self.bottom, Line::new(self.cols, b));
                    }
                    // the line now above the blank lines went on in a line that moved up
                    if self.bottom >= n {
                        self.lines[self.bottom - n].wrapped = false;
                    }
                }
            }
            'S' => self.scroll_up(p(0, 1)),
            'T' => self.scroll_down(p(0, 1)),
            'r' => {
                // like xterm, a bottom past the screen is its last row, and a region that is
                // still empty (top >= bottom) leaves everything as it was
                let t = p(0, 1) - 1;
                let b = (p(1, self.rows) - 1).min(self.rows - 1);
                if t < b {
                    self.top = t;
                    self.bottom = b;
                    self.cx = 0;
                    self.cy = 0;
                }
            }
            's' => self.save_cursor(),
            'u' => self.restore_cursor(),
            'm' => self.sgr(&ps),
            'h' | 'l' => {
                let on = f == 'h';
                if prefix == Some('?') {
                    for &m in &ps {
                        match m {
                            1 => self.app_cursor = on,
                            7 => self.autowrap = on,
                            25 => self.cursor_visible = on,
                            2004 => self.bracketed_paste = on,
                            47 | 1047 | 1049 => self.set_alt(on),
                            // mouse tracking and its encoding: turning any of them off turns
                            // tracking (or the encoding) off, like xterm.js
                            9 | 1000 | 1002 | 1003 => self.mouse = if on { m as u16 } else { 0 },
                            1005 | 1006 | 1015 => self.mouse_enc = if on { m as u16 } else { 0 },
                            _ => {}
                        }
                    }
                }
            }
            'n' => {
                // DECDSR (CSI ? 6 n) gets the DEC form of the report: CSI ? row ; col R
                let dec = if prefix == Some('?') { "?" } else { "" };
                if ps.first() == Some(&6) {
                    self.replies.extend_from_slice(format!("\x1b[{dec}{};{}R", self.cy + 1, self.cx + 1).as_bytes());
                } else if ps.first() == Some(&5) && prefix.is_none() {
                    self.replies.extend_from_slice(b"\x1b[0n");
                }
            }
            'c' => self.replies.extend_from_slice(b"\x1b[?1;0c"),
            _ => {}
        }
    }

    fn set_alt(&mut self, on: bool) {
        if on && self.alt_saved.is_none() {
            let main = std::mem::replace(&mut self.lines, vec![Line::new(self.cols, Cell::default()); self.rows]);
            self.alt_saved = Some((main, (self.cx, self.cy)));
        } else if !on {
            if let Some((main, (x, y))) = self.alt_saved.take() {
                self.lines = main;
                self.cx = x.min(self.cols - 1);
                self.cy = y.min(self.rows - 1);
                // a full-screen app that quits mid line drawing must not garble the shell
                self.g0_graphics = false;
                self.wrap_pending = false;
            }
        }
    }

    fn sgr(&mut self, ps: &[usize]) {
        if ps.is_empty() {
            self.pen = Pen::default();
            return;
        }
        let mut i = 0;
        while i < ps.len() {
            let v = ps[i];
            match v {
                0 => self.pen = Pen::default(),
                1 => self.pen.flags |= BOLD,
                2 => self.pen.flags |= DIM,
                3 => self.pen.flags |= ITALIC,
                4 => self.pen.flags |= UNDERLINE,
                7 => self.pen.flags |= INVERSE,
                22 => self.pen.flags &= !(BOLD | DIM),
                23 => self.pen.flags &= !ITALIC,
                24 => self.pen.flags &= !UNDERLINE,
                27 => self.pen.flags &= !INVERSE,
                30..=37 => self.pen.fg = Color::Idx((v - 30) as u8),
                39 => self.pen.fg = Color::Default,
                40..=47 => self.pen.bg = Color::Idx((v - 40) as u8),
                49 => self.pen.bg = Color::Default,
                90..=97 => self.pen.fg = Color::Idx((v - 90 + 8) as u8),
                100..=107 => self.pen.bg = Color::Idx((v - 100 + 8) as u8),
                // 58: underline colour, not drawn; its operands are skipped all the same
                38 | 48 | 58 => {
                    let c = match ps.get(i + 1) {
                        Some(5) => {
                            i += 2;
                            ps.get(i).map(|&n| Color::Idx(n.min(255) as u8))
                        }
                        Some(2) => {
                            i += 4;
                            match (ps.get(i - 2), ps.get(i - 1), ps.get(i)) {
                                (Some(&r), Some(&g), Some(&b)) => Some(Color::Rgb(r.min(255) as u8, g.min(255) as u8, b.min(255) as u8)),
                                _ => None,
                            }
                        }
                        _ => None,
                    };
                    if let Some(c) = c {
                        if v == 38 {
                            self.pen.fg = c;
                        } else if v == 48 {
                            self.pen.bg = c;
                        }
                    }
                }
                _ => {}
            }
            i += 1;
        }
    }

    /// Total number of lines (scrollback + screen).
    pub fn total_lines(&self) -> usize {
        self.scrollback.len() + self.rows
    }

    /// Line by absolute index (0 = oldest scrollback line).
    pub fn line(&self, i: usize) -> Option<&Line> {
        if i < self.scrollback.len() {
            self.scrollback.get(i)
        } else {
            self.lines.get(i - self.scrollback.len())
        }
    }

    pub fn line_text(&self, i: usize, from: usize, to: usize) -> String {
        let mut s = String::new();
        if let Some(l) = self.line(i) {
            for c in &l[from.min(l.len())..to.min(l.len())] {
                // '\0' is the second cell of a wide char
                if c.ch != '\0' {
                    s.push(c.ch);
                }
                s.push_str(self.mark(c));
            }
        }
        s
    }

    /// Whether line `i` goes on in line `i + 1` (the terminal wrapped it there). The history's
    /// last line never goes on in the alt screen's top line.
    pub fn wraps(&self, i: usize) -> bool {
        self.line(i).is_some_and(|l| l.wrapped) && i + 1 < self.total_lines() && !(self.in_alt_screen() && i + 1 == self.scrollback.len())
    }

    /// The text from absolute (line, col) `s` to `e`: lines end with CRLF and lose their
    /// trailing blanks, except a wrapped line, which the next one continues as it is (a long
    /// URL or path the terminal wrapped copies as one line, like VS Code).
    pub fn text(&self, s: (usize, usize), e: (usize, usize)) -> String {
        let mut out = String::new();
        for line in s.0..=e.0 {
            let from = if line == s.0 { s.1 } else { 0 };
            let wrapped = line < e.0 && self.wraps(line);
            // a wrapped history line is as wide as the screen it wrapped on
            let to = if line == e.0 { e.1 } else if wrapped { usize::MAX } else { self.cols };
            let t = self.line_text(line, from, to);
            if wrapped {
                out.push_str(&t);
            } else {
                out.push_str(t.trim_end());
                if line < e.0 {
                    out.push_str("\r\n");
                }
            }
        }
        out
    }

    /// The matches of `search` in the history and the screen (on the alt screen, which has no
    /// history, the screen only), lines the terminal wrapped joined into one like VS Code's
    /// terminal find: at most `limit`, as spans of absolute (line, col) with the end col after
    /// the last cell, and whether there were more. Empty matches (`^`, `\b`) are left out.
    pub fn find(&self, search: &mut crate::find::Search, limit: usize) -> (Vec<Span>, bool) {
        let total = self.total_lines();
        let mut li = if self.in_alt_screen() { self.scrollback.len() } else { 0 };
        let (mut texts, mut starts) = (Vec::new(), Vec::new());
        while li < total {
            starts.push(li);
            let mut t = String::new();
            loop {
                for c in self.line(li).map_or(&[][..], |l| &l[..]) {
                    if c.ch != '\0' {
                        t.push(c.ch);
                    }
                    t.push_str(self.mark(c));
                }
                li += 1;
                if li >= total || !self.wraps(li - 1) {
                    break;
                }
            }
            t.truncate(t.trim_end_matches(' ').len());
            texts.push(t);
        }
        let (ranges, capped) = search.all(&texts, None, limit);
        // the cell of char `idx` of joined line `k`, and its width: a walk along the cells that
        // only goes forward, since the matches come in order and don't overlap
        let mut walk = (usize::MAX, 0usize, 0usize, 0usize);
        let mut cell_of = |k: usize, idx: usize| -> Option<(usize, usize, usize)> {
            if walk.0 != k || walk.3 > idx {
                walk = (k, starts[k], 0, 0);
            }
            let (_, line, col, at) = &mut walk;
            loop {
                let l = self.line(*line)?;
                if *col >= l.len() {
                    if !self.wraps(*line) {
                        return None;
                    }
                    (*line, *col) = (*line + 1, 0);
                    continue;
                }
                let c = &l[*col];
                let n = if c.ch == '\0' { 0 } else { 1 + self.mark(c).chars().count() };
                if n > 0 && idx < *at + n {
                    return Some((*line, *col, if l.get(*col + 1).is_some_and(|x| x.ch == '\0') { 2 } else { 1 }));
                }
                *at += n;
                *col += 1;
            }
        };
        let mut out = Vec::with_capacity(ranges.len());
        for (a, b) in ranges {
            // a regular expression can match a line break: such a match is left out too
            if a.0 != b.0 || a.1 >= b.1 {
                continue;
            }
            let (Some(s), Some(e)) = (cell_of(a.0, a.1), cell_of(a.0, b.1 - 1)) else { continue };
            out.push(((s.0, s.1), (e.0, e.1 + e.2)));
        }
        (out, capped)
    }
}

/// The folder an OSC string reports as the shell's current one: OSC 7 (`7;file://host/path`),
/// VS Code's shell integration (`633;P;Cwd=path`), Windows Terminal's / ConEmu's `9;9;"path"`
/// (oh-my-posh, PowerShell prompts) and iTerm2's `1337;CurrentDir=path`. Only a local drive
/// path is taken (also as Git Bash spells it, `/c/x`): links are looked up from it on hover.
pub fn osc_cwd(osc: &str) -> Option<std::path::PathBuf> {
    let p = if let Some(u) = osc.strip_prefix("7;") {
        file_uri_path(u)?
    } else if let Some(v) = osc.strip_prefix("633;P;Cwd=") {
        if v.get(..7).is_some_and(|s| s.eq_ignore_ascii_case("file://")) {
            file_uri_path(v)?
        } else {
            unescape_633(v)
        }
    } else if let Some(v) = osc.strip_prefix("9;9;") {
        v.trim_matches('"').to_string()
    } else {
        osc.strip_prefix("1337;CurrentDir=")?.to_string()
    };
    local_path(&p).map(Into::into)
}

/// The path of a `file:` URI that names this machine (no host, `localhost` or its own name,
/// as `ls --hyperlink` writes it), percent-decoded; None for another host, which is never
/// looked up.
pub fn file_uri_path(u: &str) -> Option<String> {
    let rest = u.get(..7).filter(|p| p.eq_ignore_ascii_case("file://")).map(|_| &u[7..])?;
    let (host, path) = rest.split_at(rest.find('/')?);
    let me = std::env::var("COMPUTERNAME").unwrap_or_default();
    let host = host.split('.').next().unwrap_or("");
    if !(host.is_empty() || host.eq_ignore_ascii_case("localhost") || (!me.is_empty() && host.eq_ignore_ascii_case(&me))) {
        return None;
    }
    Some(crate::cli::percent_decode(path))
}

/// `p` as a Windows drive path (`C:\x`) when it is one: `C:\x`, `C:/x`, `/C:/x` (a file URI's
/// path) or `/c/x` (Git Bash / MSYS); None for anything else (relative, UNC, a Linux path).
pub fn local_path(p: &str) -> Option<String> {
    let c: Vec<char> = p.chars().take(4).collect();
    let sep = |i: usize| c.get(i).is_none_or(|&x| x == '/' || x == '\\');
    let s = if c.len() >= 2 && c[0].is_ascii_alphabetic() && c[1] == ':' && sep(2) {
        p.to_string()
    } else if c.len() >= 3 && c[0] == '/' && c[1].is_ascii_alphabetic() && c[2] == ':' && sep(3) {
        p[1..].to_string()
    } else if c.len() >= 2 && c[0] == '/' && c[1].is_ascii_alphabetic() && sep(2) {
        format!("{}:{}", c[1].to_ascii_uppercase(), &p[2..])
    } else {
        return None;
    };
    let mut s = s.replace('/', "\\");
    if s.len() == 2 {
        s.push('\\');
    }
    (s.len() <= 1024 && !s.contains('\0')).then_some(s)
}

/// Undoes the escaping of VS Code's shell integration values: `\\` is `\`, `\xAB` a byte.
fn unescape_633(v: &str) -> String {
    let b = v.as_bytes();
    let hex = |i: usize| b.get(i).and_then(|&c| (c as char).to_digit(16));
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\' && b.get(i + 1) == Some(&b'\\') {
            out.push(b'\\');
            i += 2;
        } else if b[i] == b'\\' && b.get(i + 1) == Some(&b'x') && hex(i + 2).is_some() && hex(i + 3).is_some() {
            out.push((hex(i + 2).unwrap() * 16 + hex(i + 3).unwrap()) as u8);
            i += 4;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The report of a mouse event to an application that turned mouse tracking on (`mode`, in
/// encoding `enc`, see `Screen::mouse`): `code` is the button (0 left, 1 middle, 2 right, 64 / 65
/// wheel up / down) plus 32 for a motion and 4 / 8 / 16 for Shift / Alt / Ctrl, `col` and `row`
/// count from 1. None when the mode doesn't report the event (X10 only reports presses, 1000
/// no motion, 1002 only motion with a button down) or the encoding can't hold the position.
pub fn mouse_report(mode: u16, enc: u16, code: u8, col: usize, row: usize, release: bool) -> Option<Vec<u8>> {
    let motion = code & 32 != 0;
    let ok = match mode {
        9 => !release && !motion,
        1000 => !motion,
        1002 => !motion || code & 3 != 3,
        1003 => true,
        _ => false,
    };
    if !ok {
        return None;
    }
    // X10 mode reports no modifiers; the encodings other than SGR report a release as button 3
    let code = if mode == 9 { code & !28 } else { code };
    let legacy = if release { code | 3 } else { code } as u32 + 32;
    Some(match enc {
        1006 => format!("\x1b[<{code};{col};{row}{}", if release { 'm' } else { 'M' }).into_bytes(),
        1015 => format!("\x1b[{legacy};{col};{row}M").into_bytes(),
        1005 => {
            let ch = |v: usize| char::from_u32(v as u32 + 32).filter(|_| v + 32 < 2048);
            format!("\x1b[M{}{}{}", char::from_u32(legacy)?, ch(col)?, ch(row)?).into_bytes()
        }
        _ => {
            if col + 32 > 255 || row + 32 > 255 {
                return None;
            }
            vec![0x1b, b'[', b'M', legacy as u8, (col + 32) as u8, (row + 32) as u8]
        }
    })
}

/// How many lines pasted `text` is, when VS Code's multi-line paste warning
/// (`terminal.integrated.enableMultiLinePasteWarning` "auto") asks before pasting it, else 0:
/// not when the shell takes a bracketed paste (it doesn't run the lines one by one), nor for
/// one line, with or without the line break of a command copied with its end of line.
pub fn paste_warning_lines(text: &str, bracketed: bool) -> usize {
    let lines: Vec<&str> = text.split('\n').collect();
    if bracketed || lines.len() == 1 || (lines.len() == 2 && lines[1].trim().is_empty()) {
        0
    } else {
        lines.len()
    }
}

/// The input that runs `text` in a shell ("Terminal: Run Selected Text In Active Terminal"):
/// its line breaks are Enter, it goes in a bracketed paste when the shell asked for one, and
/// Enter runs it (one Enter: the text's own last line break is not doubled).
pub fn run_input(text: &str, bracketed: bool) -> Vec<u8> {
    let t = text.trim_end_matches(['\r', '\n']).replace("\r\n", "\r").replace('\n', "\r");
    let mut s = if bracketed { format!("\x1b[200~{}\x1b[201~", t.replace('\x1b', "")) } else { t };
    s.push('\r');
    s.into_bytes()
}

// ---------------------------------------------------------------- colors

pub fn ansi_color(idx: u8, dark: bool) -> u32 {
    const DARK: [u32; 16] = [0x000000, 0xCD3131, 0x0DBC79, 0xE5E510, 0x2472C8, 0xBC3FBC, 0x11A8CD, 0xE5E5E5, 0x666666, 0xF14C4C, 0x23D18B, 0xF5F543, 0x3B8EEA, 0xD670D6, 0x29B8DB, 0xE5E5E5];
    const LIGHT: [u32; 16] = [0x000000, 0xCD3131, 0x00BC00, 0x949800, 0x0451A5, 0xBC05BC, 0x0598BC, 0x555555, 0x666666, 0xCD3131, 0x14CE14, 0xB5BA00, 0x0451A5, 0xBC05BC, 0x0598BC, 0xA5A5A5];
    let rgb = if idx < 16 {
        if dark { DARK[idx as usize] } else { LIGHT[idx as usize] }
    } else if idx < 232 {
        let i = idx as u32 - 16;
        let level = |v: u32| if v == 0 { 0 } else { 55 + v * 40 };
        (level(i / 36) << 16) | (level((i / 6) % 6) << 8) | level(i % 6)
    } else {
        let g = 8 + (idx as u32 - 232) * 10;
        (g << 16) | (g << 8) | g
    };
    crate::theme::hex(rgb)
}

// ----------------------------------------------------------------- input

/// History lines a wheel `delta` scrolls (`per_notch` a 120 notch, > 0 goes up). `acc` keeps
/// the part of a line not scrolled yet, so the small deltas of a precision touchpad add up;
/// turning the wheel back drops it.
pub fn wheel_lines(acc: &mut i32, delta: i32, per_notch: i32) -> i32 {
    if (*acc > 0 && delta < 0) || (*acc < 0 && delta > 0) {
        *acc = 0;
    }
    *acc = acc.saturating_add(delta.saturating_mul(per_notch));
    let lines = *acc / 120;
    *acc %= 120;
    lines
}

/// Translates a non-character key (WM_KEYDOWN) into the VT input sequence.
pub fn key_sequence(vk: u16, ctrl: bool, shift: bool, alt: bool, app_cursor: bool) -> Option<Vec<u8>> {
    let modc = 1 + (shift as u8) + 2 * (alt as u8) + 4 * (ctrl as u8);
    let csi_mod = |base: &str, letter: char| -> Vec<u8> {
        if modc > 1 {
            format!("\x1b[1;{modc}{letter}").into_bytes()
        } else {
            format!("{base}{letter}").into_bytes()
        }
    };
    let arrow = |letter: char| -> Vec<u8> {
        if modc > 1 {
            format!("\x1b[1;{modc}{letter}").into_bytes()
        } else if app_cursor {
            format!("\x1bO{letter}").into_bytes()
        } else {
            format!("\x1b[{letter}").into_bytes()
        }
    };
    let tilde = |n: u8| -> Vec<u8> {
        if modc > 1 {
            format!("\x1b[{n};{modc}~").into_bytes()
        } else {
            format!("\x1b[{n}~").into_bytes()
        }
    };
    Some(match vk {
        0x26 => arrow('A'),
        0x28 => arrow('B'),
        0x27 => arrow('C'),
        0x25 => arrow('D'),
        0x24 => csi_mod("\x1b[", 'H'),
        0x23 => csi_mod("\x1b[", 'F'),
        0x2D => tilde(2),
        0x2E => tilde(3),
        0x21 => tilde(5),
        0x22 => tilde(6),
        0x70 => csi_mod("\x1bO", 'P'),
        0x71 => csi_mod("\x1bO", 'Q'),
        0x72 => csi_mod("\x1bO", 'R'),
        0x73 => csi_mod("\x1bO", 'S'),
        0x74 => tilde(15),
        0x75 => tilde(17),
        0x76 => tilde(18),
        0x77 => tilde(19),
        0x78 => tilde(20),
        0x79 => tilde(21),
        0x7A => tilde(23),
        0x7B => tilde(24),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(s: &Screen, row: usize) -> String {
        s.lines[row].iter().map(|c| c.ch).filter(|&c| c != '\0').collect::<String>().trim_end().to_string()
    }

    /// ConPTY keeps its output pipe open after the process exits: the exit must still be seen.
    #[test]
    fn process_exit_is_reported() {
        let comspec = std::env::var("ComSpec").unwrap_or_else(|_| r"C:\Windows\System32\cmd.exe".into());
        let pending = Arc::new(AtomicBool::new(false));
        let (pty, rx) = Pty::spawn(&format!("\"{comspec}\" /d /c echo hello"), &std::env::temp_dir(), 80, 24, std::ptr::null_mut(), 0, pending).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let mut out = Vec::new();
        let mut exited = false;
        while std::time::Instant::now() < deadline {
            match rx.recv_timeout(std::time::Duration::from_millis(200)) {
                Ok(TermEvent::Data(d)) => out.extend(d),
                Ok(TermEvent::Exited) => {
                    exited = true;
                    break;
                }
                Err(_) => {}
            }
        }
        assert!(exited, "no exit event; output: {}", String::from_utf8_lossy(&out));
        assert!(String::from_utf8_lossy(&out).contains("hello"));
        assert_eq!(pty.exit_code(), Some(0));
        pty.resize(100, 30); // the closed pseudo console is not used
    }

    #[test]
    fn prints_and_wraps() {
        let mut s = Screen::new(5, 3);
        s.feed(b"hello world");
        assert_eq!(text(&s, 0), "hello");
        assert_eq!(text(&s, 1), " worl");
        assert_eq!(text(&s, 2), "d");
    }

    #[test]
    fn scrolls_into_history() {
        let mut s = Screen::new(10, 2);
        s.feed(b"a\r\nb\r\nc\r\nd");
        assert_eq!(s.scrollback.len(), 2);
        assert_eq!(text(&s, 0), "c");
        assert_eq!(text(&s, 1), "d");
        assert_eq!(s.line_text(0, 0, 1), "a");
    }

    #[test]
    fn cursor_erase_and_colors() {
        let mut s = Screen::new(10, 3);
        s.feed(b"\x1b[2;3Hxy\x1b[1;31mZ\x1b[0m\x1b[1;1Habcdef\x1b[1;3H\x1b[K");
        assert_eq!(text(&s, 0), "ab");
        assert_eq!(text(&s, 1), "  xyZ");
        assert_eq!(s.lines[1][4].fg, Color::Idx(1));
        assert_eq!(s.lines[1][4].flags & BOLD, BOLD);
        s.feed(b"\x1b[38;2;10;20;30mT\x1b[48;5;200mU");
        assert_eq!(s.lines[0][2].fg, Color::Rgb(10, 20, 30));
        assert_eq!(s.lines[0][3].bg, Color::Idx(200));
        // colon sub-parameters; an underline colour (58) leaves the pen alone
        s.feed(b"\x1b[0m\x1b[2;1H\x1b[4mA\x1b[4:0mB\x1b[38:2::1:2:3mC\x1b[58;2;0;2;0mD\x1b[4:3mE");
        assert_eq!(s.lines[1][0].flags & UNDERLINE, UNDERLINE);
        assert_eq!(s.lines[1][1].flags & UNDERLINE, 0);
        assert_eq!(s.lines[1][2].fg, Color::Rgb(1, 2, 3));
        assert_eq!((s.lines[1][3].fg, s.lines[1][3].flags & DIM), (Color::Rgb(1, 2, 3), 0));
        assert_eq!(s.lines[1][4].flags & UNDERLINE, UNDERLINE);
    }

    #[test]
    fn title_utf8_and_alt_screen() {
        let mut s = Screen::new(10, 2);
        s.feed("\x1b]0;my title\x07h\u{e9}".as_bytes()[..14].as_ref());
        s.feed(&"\x1b]0;my title\x07h\u{e9}".as_bytes()[14..]);
        assert_eq!(s.title, "my title");
        assert_eq!(text(&s, 0), "h\u{e9}");
        s.feed(b"\x1b[?1049h\x1b[HALT");
        assert!(s.in_alt_screen());
        assert_eq!(text(&s, 0), "ALT");
        s.feed(b"\x1b[?1049l");
        assert_eq!(text(&s, 0), "h\u{e9}");
    }

    #[test]
    fn dsr_reply_and_keys() {
        let mut s = Screen::new(10, 5);
        s.feed(b"\x1b[3;4H\x1b[6n");
        assert_eq!(s.replies, b"\x1b[3;4R");
        assert_eq!(key_sequence(0x26, false, false, false, false).unwrap(), b"\x1b[A");
        assert_eq!(key_sequence(0x26, false, false, false, true).unwrap(), b"\x1bOA");
        assert_eq!(key_sequence(0x25, true, false, false, false).unwrap(), b"\x1b[1;5D");
        assert_eq!(key_sequence(0x2E, false, false, false, false).unwrap(), b"\x1b[3~");
    }

    #[test]
    fn wide_and_zero_width_chars() {
        let mut s = Screen::new(5, 3);
        s.feed("a\u{4E2D}b".as_bytes());
        assert_eq!(s.lines[0][1].ch, '\u{4E2D}');
        assert_eq!(s.lines[0][2].ch, '\0');
        assert_eq!(s.cx, 4);
        assert_eq!(s.line_text(0, 0, 5).trim_end(), "a\u{4E2D}b");
        // a combining mark takes no cell; a wide char that does not fit wraps first
        s.feed("e\u{301}\u{1F600}".as_bytes());
        assert_eq!(text(&s, 0), "a\u{4E2D}be");
        assert_eq!(s.lines[1][0].ch, '\u{1F600}');
        assert_eq!((s.cx, s.cy), (2, 1));
        // overwriting half of a wide char blanks the other half
        s.feed(b"\x1b[1;3Hx");
        assert_eq!(s.lines[0][1].ch, ' ');
        assert_eq!(s.lines[0][2].ch, 'x');
        // deleting a wide char's first cell leaves no orphan spacer that later blanks a neighbour
        let mut s = Screen::new(6, 2);
        s.feed("a\u{4E2D}b\x1b[1;2H\x1b[P".as_bytes());
        assert_eq!(text(&s, 0), "a b");
        s.feed(b"\x1b[1;3Hx");
        assert_eq!(text(&s, 0), "a x");
    }

    #[test]
    fn prefixed_and_intermediate_csi_ignored() {
        let mut s = Screen::new(10, 5);
        s.feed(b"\x1b[3;4H\x1b[s\x1b[1;1H\x1b[>4;2m\x1b[>1u\x1b[<u\x1b[=1u\x1b[?u\x1b[2 q\x1b[3 A");
        assert_eq!((s.cx, s.cy), (0, 0));
        assert_eq!(s.pen.flags, 0);
        s.feed(b"\x1b[2;4r\x1b[?r\x1b[5;5H\x1b[?S");
        assert_eq!((s.top, s.bottom), (1, 3));
        assert_eq!((s.cx, s.cy), (4, 4));
        s.feed(b"\x1b[>c\x1b[=c");
        assert!(s.replies.is_empty());
        s.feed(b"\x1b[?25l\x1b[u");
        assert!(!s.cursor_visible);
        assert_eq!((s.cx, s.cy), (3, 2));
    }

    #[test]
    fn dcs_and_apc_consumed() {
        let mut s = Screen::new(20, 2);
        s.feed(b"a\x1bP+q544e\x1b\\b\x1b_Gf=24;AAAA\x07c\x1b^pm\x1b\\d\x1bXsos\x1b\\e");
        assert_eq!(text(&s, 0), "abcde");
        // an ESC that is not ST ends the string and starts a new sequence
        s.feed(b"\x1b]0;t\x1b[1;1HZ");
        assert_eq!(text(&s, 0), "Zbcde");
        s.feed(b"\x1b P\x1b%Gx");
        assert_eq!(text(&s, 0), "Zxcde");
    }

    #[test]
    fn scroll_counts_clamped() {
        let mut s = Screen::new(10, 3);
        s.feed(b"a\r\nb\r\nc\x1b[99999999S\x1b[99999999T");
        assert_eq!(s.scrollback.len(), 3);
        assert_eq!(text(&s, 0), "");
        s.feed(b"\x1b[2;5Hx\x1b[L");
        assert_eq!((s.cx, s.cy), (0, 1));
    }

    #[test]
    fn pending_wrap_saved_and_kept() {
        let mut s = Screen::new(3, 3);
        s.feed(b"abc\x1b7\x1b[1;1H\x1b8\x1b[?25h\x1b[0md");
        assert_eq!(text(&s, 0), "abc");
        assert_eq!(text(&s, 1), "d");
        s.feed(b"\x1b[3;1Hxyz\x1bMq");
        assert_eq!(text(&s, 1), "d q");
    }

    #[test]
    fn dec_special_graphics() {
        let mut s = Screen::new(10, 2);
        s.feed(b"\x1b(0lqk\x1b(Bq\x1b(0x");
        assert_eq!(text(&s, 0), "\u{250C}\u{2500}\u{2510}q\u{2502}");
        s.feed(b"\x1b[?1049h\x1b[?1049lq");
        assert_eq!(s.lines[0][5].ch, 'q');
    }

    #[test]
    fn shrink_drops_blank_rows_below_cursor() {
        let mut s = Screen::new(10, 5);
        s.feed(b"a\r\nb");
        s.resize(10, 3);
        assert!(s.scrollback.is_empty());
        assert_eq!((text(&s, 0), s.cy), ("a".into(), 1));
        s.feed(b"\r\nc\r\nd");
        s.resize(10, 2);
        assert_eq!(s.scrollback.len(), 2);
        assert_eq!(text(&s, 1), "d");
    }

    /// A shrink pushes lines into a full history (trimming its front): the selection and a view
    /// scrolled into the history stay on the same text.
    #[test]
    fn resize_keeps_selection_and_view() {
        let mut s = Screen::new(10, 5);
        s.max_scrollback = 4;
        s.feed(b"0\r\n1\r\n2\r\n3\r\n4\r\n5\r\n6\r\n7\r\n8\r\n9");
        let top = |s: &Screen, scroll: usize| s.line_text(s.total_lines() - s.rows - scroll, 0, 1);
        let (mut scroll, mut sel) = (2, Some(((5, 0), (5, 1))));
        assert_eq!((s.line_text(5, 0, 1), top(&s, scroll)), ("6".into(), "3".into()));
        let mark = s.history_mark();
        s.resize(10, 3);
        assert_eq!((s.scrollback.len(), s.trimmed), (4, 3));
        s.follow_history(mark, &mut scroll, &mut sel);
        let ((l, _), _) = sel.unwrap();
        assert_eq!((s.line_text(l, 0, 1), top(&s, scroll)), ("6".into(), "3".into()));
        // a selection whose lines left the history is dropped
        let mut sel = Some(((0, 0), (1, 1)));
        let mark = s.history_mark();
        s.resize(10, 2);
        s.follow_history(mark, &mut scroll, &mut sel);
        assert!(sel.is_none());
    }

    /// Shrinking on the alt screen moves the saved main screen's top lines into the history.
    #[test]
    fn alt_screen_shrink_keeps_main_history() {
        let mut s = Screen::new(10, 4);
        s.feed(b"a\r\nb\r\nc\r\nd\x1b[?1049h\x1b[HALT");
        s.resize(10, 2);
        assert_eq!(s.scrollback.len(), 2);
        assert_eq!((s.line_text(0, 0, 1), s.line_text(1, 0, 1)), ("a".into(), "b".into()));
        s.feed(b"\x1b[?1049l");
        assert_eq!((text(&s, 0), text(&s, 1), s.cy), ("c".into(), "d".into(), 1));
        // growing back adds blank rows below
        s.feed(b"\x1b[?1049h");
        s.resize(10, 3);
        s.feed(b"\x1b[?1049l");
        assert_eq!((text(&s, 0), text(&s, 1), text(&s, 2)), ("c".into(), "d".into(), "".into()));
    }

    #[test]
    fn wheel_adds_up_small_deltas() {
        let mut acc = 0;
        assert_eq!(wheel_lines(&mut acc, 120, 3), 3);
        assert_eq!(wheel_lines(&mut acc, -240, 3), -6);
        // a precision touchpad's small deltas: 30 * 3 = 90 per 120, one line per 40
        let lines: i32 = (0..8).map(|_| wheel_lines(&mut acc, 30, 3)).sum();
        assert_eq!(lines, 6);
        assert_eq!(wheel_lines(&mut acc, 20, 3), 0);
        assert_eq!(wheel_lines(&mut acc, 20, 3), 1);
        // turning back drops what was left of the other direction
        assert_eq!(wheel_lines(&mut acc, 30, 3), 0);
        assert_eq!(wheel_lines(&mut acc, -30, 3), 0);
        assert_eq!(wheel_lines(&mut acc, -20, 3), -1);
    }

    /// C0 controls inside an escape sequence run and the sequence goes on (like xterm).
    #[test]
    fn controls_inside_escape_sequences() {
        let mut s = Screen::new(10, 3);
        // ESC ESC starts the escape over
        s.feed(b"\x1b\x1b[31mX");
        assert_eq!(text(&s, 0), "X");
        assert_eq!(s.lines[0][0].fg, Color::Idx(1));
        s.feed(b"\x1b[0m\x1b[1;1Hab\x1b\r(0q");
        assert_eq!(text(&s, 0), "\u{2500}b");
        s.feed(b"\x1b(\x08Bq");
        assert_eq!((text(&s, 0), s.cx), ("qb".into(), 1));
        s.feed(b"\x1b\n7");
        assert_eq!((s.saved.0, s.saved.1), (1, 1));
        // CAN cancels it
        s.feed(b"\x1b\x18Z");
        assert_eq!(text(&s, 1), " Z");
    }

    #[test]
    fn scroll_region_bottom_clamped() {
        let mut s = Screen::new(10, 8);
        s.feed(b"\x1b[3;3H\x1b[5;99r");
        assert_eq!((s.top, s.bottom, s.cx, s.cy), (4, 7, 0, 0));
        // a region left empty after clamping changes nothing
        s.feed(b"\x1b[3;3H\x1b[8;99r\x1b[4;2r");
        assert_eq!((s.top, s.bottom, s.cx, s.cy), (4, 7, 2, 2));
        s.feed(b"\x1b[r");
        assert_eq!((s.top, s.bottom), (0, 7));
    }

    #[test]
    fn dec_cursor_report() {
        let mut s = Screen::new(10, 5);
        s.feed(b"\x1b[3;4H\x1b[?6n\x1b[?5n");
        assert_eq!(s.replies, b"\x1b[?3;4R");
    }

    #[test]
    fn overlong_csi_ignored() {
        let mut s = Screen::new(10, 3);
        // 300 bytes of parameters: cut short it would be read as some other SGR
        let long = format!("\x1b[{}31mX", "1;".repeat(150));
        s.feed(long.as_bytes());
        assert_eq!(text(&s, 0), "X");
        assert_eq!((s.lines[0][0].fg, s.lines[0][0].flags), (Color::Default, 0));
        // a long but sane one still works
        let sane = format!("\x1b[{}31mY", "0;".repeat(40));
        s.feed(sane.as_bytes());
        assert_eq!(s.lines[0][1].fg, Color::Idx(1));
    }

    /// The combining marks fit in the cell's padding: the history costs no more per cell.
    #[test]
    fn cell_stays_16_bytes() {
        assert_eq!(std::mem::size_of::<Cell>(), 16);
    }

    #[test]
    fn char_widths() {
        let zero = ['\u{301}', '\u{94D}', '\u{941}', '\u{E31}', '\u{E48}', '\u{5B4}', '\u{64E}', '\u{670}', '\u{1AB0}', '\u{1DC4}', '\u{20D7}', '\u{FE21}', '\u{200D}', '\u{FE0F}', '\u{3099}'];
        for c in zero {
            assert_eq!(width(c), 0, "{:X}", c as u32);
        }
        let wide = ['\u{1F7E0}', '\u{1F7EB}', '\u{1F004}', '\u{1F0CF}', '\u{1F18E}', '\u{1F195}', '\u{1F201}', '\u{1F250}', '\u{4E2D}', '\u{AC00}', '\u{FF21}', '\u{3000}', '\u{1F600}', '\u{1F9E0}', '\u{1FAE0}', '\u{20BB7}'];
        for c in wide {
            assert_eq!(width(c), 2, "{:X}", c as u32);
        }
        // spacing marks, Yijing hexagrams and text-presentation emoji take one cell
        for c in ['a', '\u{E9}', '\u{93E}', '\u{4DC0}', '\u{1F321}', '\u{1F5A5}', '\u{2500}', '\u{1F1E6}'] {
            assert_eq!(width(c), 1, "{:X}", c as u32);
        }
    }

    #[test]
    fn combining_marks_kept_with_their_char() {
        let mut s = Screen::new(6, 2);
        s.feed("e\u{301}x\u{4E2D}\u{302}\u{303}".as_bytes());
        assert_eq!((s.lines[0][1].ch, s.cx), ('x', 4));
        assert_eq!(s.line_text(0, 0, 6).trim_end(), "e\u{301}x\u{4E2D}\u{302}\u{303}");
        // at the last column, with a wrap pending, a mark goes with the char just written
        let mut s = Screen::new(3, 2);
        s.feed("abc\u{308}d".as_bytes());
        assert_eq!(s.line_text(0, 0, 3), "abc\u{308}");
        // overwriting the char drops its marks; a mark at the start of a line is dropped
        s.feed("\x1b[1;3HZ\r\n\u{301}q".as_bytes());
        assert_eq!((s.line_text(0, 0, 3), s.line_text(1, 0, 3).trim_end().to_string()), ("abZ".into(), "q".into()));
        // a sequence is stored once
        s.feed("\x1b[2;1Ha\u{308}b\u{308}".as_bytes());
        assert_eq!(s.extras.len(), 1);
        assert_eq!(s.text((1, 0), (1, 3)), "a\u{308}b\u{308}");
    }

    /// OSC 8 hyperlinks go on the cells written while they are on, in the cells' side table.
    #[test]
    fn hyperlinks_on_cells() {
        let mut s = Screen::new(10, 3);
        s.feed("a\x1b]8;id=1;https://x.dev/a;b\x1b\\li\u{301}nk\x1b]8;;\x1b\\z".as_bytes());
        assert_eq!(s.link(&s.lines[0][0]), None);
        assert_eq!(s.link(&s.lines[0][1]), Some("https://x.dev/a;b"));
        assert_eq!((s.link(&s.lines[0][2]), s.mark(&s.lines[0][2])), (Some("https://x.dev/a;b"), "\u{301}"));
        assert_eq!(s.link(&s.lines[0][4]), Some("https://x.dev/a;b"));
        assert_eq!(s.link(&s.lines[0][5]), None);
        assert_eq!(s.line_text(0, 0, 6), "ali\u{301}nkz");
        // the same link again is stored once; RIS ends it
        s.feed(b"\x1b]8;;https://x.dev/a;b\x07q\x1bcr");
        assert_eq!(s.links.iter().flatten().count(), 1);
        assert_eq!(s.link(&s.lines[0][0]), None);
    }

    /// Links no cell shows any more are freed once the tables are full: output full of
    /// distinct links keeps the tables bounded and still links the newest ones.
    #[test]
    fn hyperlink_tables_bounded() {
        let mut s = Screen::new(20, 2);
        s.max_scrollback = 10;
        for i in 0..3000 {
            s.feed(format!("\x1b]8;;https://x.dev/{i}\x07L\x1b]8;;\x07\r\n").as_bytes());
        }
        assert!(s.links.len() <= MAX_LINKS && s.extras.len() <= MAX_EXTRAS);
        assert_eq!(s.link(&s.scrollback.back().unwrap()[0]), Some("https://x.dev/2998"));
        assert_eq!(s.link(&s.lines[0][0]), Some("https://x.dev/2999"));
    }

    #[test]
    fn shell_cwd_reports() {
        let mut s = Screen::new(10, 2);
        s.feed(b"\x1b]7;file:///C:/Users/me%20x\x07");
        assert_eq!(s.cwd.as_deref(), Some(std::path::Path::new(r"C:\Users\me x")));
        s.feed(b"\x1b]633;P;Cwd=D:\\\\src\\x3bx\x1b\\");
        assert_eq!(s.cwd.as_deref(), Some(std::path::Path::new(r"D:\src;x")));
        s.feed(b"\x1b]9;9;\"E:\\w\"\x07");
        assert_eq!(s.cwd.as_deref(), Some(std::path::Path::new(r"E:\w")));
        s.feed(b"\x1b]7;file://localhost/c/git/x\x07");
        assert_eq!(s.cwd.as_deref(), Some(std::path::Path::new(r"C:\git\x")));
        // another host, a Linux path, a notification, a UNC path: ignored
        for o in ["7;file://192.0.2.1/C:/x", "7;file:///home/me", "9;hello", r"633;P;Cwd=\\\\h\\s"] {
            assert_eq!(osc_cwd(o), None, "{o}");
        }
        s.feed(b"\x1bc");
        assert_eq!(s.cwd.as_deref(), Some(std::path::Path::new(r"C:\git\x")));
    }

    #[test]
    fn mouse_modes_and_reports() {
        let mut s = Screen::new(10, 2);
        s.feed(b"\x1b[?1000h\x1b[?1006h");
        assert_eq!((s.mouse, s.mouse_enc), (1000, 1006));
        assert_eq!(mouse_report(1000, 1006, 0, 3, 2, false).unwrap(), b"\x1b[<0;3;2M");
        assert_eq!(mouse_report(1000, 1006, 0, 3, 2, true).unwrap(), b"\x1b[<0;3;2m");
        assert_eq!(mouse_report(1000, 1006, 32, 3, 2, false), None);
        assert_eq!(mouse_report(1002, 1006, 32, 3, 2, false).unwrap(), b"\x1b[<32;3;2M");
        assert_eq!(mouse_report(1002, 1006, 35, 3, 2, false), None);
        assert_eq!(mouse_report(1003, 1006, 35, 3, 2, false).unwrap(), b"\x1b[<35;3;2M");
        assert_eq!(mouse_report(1000, 0, 0, 1, 1, true).unwrap(), b"\x1b[M#!!");
        assert_eq!(mouse_report(1000, 0, 0, 300, 1, false), None);
        assert_eq!(mouse_report(1000, 1015, 64, 5, 6, false).unwrap(), b"\x1b[96;5;6M");
        assert_eq!(mouse_report(1000, 1005, 0, 300, 1, false).unwrap(), "\x1b[M \u{14C}!".as_bytes());
        assert_eq!(mouse_report(9, 0, 16, 1, 1, false).unwrap(), b"\x1b[M !!");
        assert_eq!(mouse_report(9, 0, 0, 1, 1, true), None);
        // turned off, and reset with the terminal
        s.feed(b"\x1b[?1003h\x1b[?1000l");
        assert_eq!(s.mouse, 0);
        s.feed(b"\x1b[?1002h\x1bc");
        assert_eq!((s.mouse, s.mouse_enc), (0, 0));
    }

    /// Find joins the lines the terminal wrapped, and maps matches back to their cells.
    #[test]
    fn find_in_history_and_screen() {
        let mut s = Screen::new(5, 2);
        s.feed("one\r\nabcdefgh\r\n\u{4E2D}x one".as_bytes());
        let mut q = crate::find::Search::new("one", false, false, false).unwrap().unwrap();
        let (m, capped) = s.find(&mut q, 100);
        assert!(!capped);
        // "\u{4E2D}x o" / "ne": the second one spans the wrap
        assert_eq!(m, vec![((0, 0), (0, 3)), ((3, 4), (4, 2))]);
        let mut q = crate::find::Search::new("efg", false, false, false).unwrap().unwrap();
        assert_eq!(s.find(&mut q, 100).0, vec![((1, 4), (2, 2))]);
        let mut q = crate::find::Search::new("\u{4E2D}X", false, false, false).unwrap().unwrap();
        assert_eq!(s.find(&mut q, 100).0, vec![((3, 0), (3, 3))]);
        let mut q = crate::find::Search::new("o|^", false, false, true).unwrap().unwrap();
        assert_eq!(s.find(&mut q, 100).0.len(), 2);
        assert!(s.find(&mut q, 1).1);
    }

    #[test]
    fn paste_warning_and_run_input() {
        assert_eq!(paste_warning_lines("ls", false), 0);
        assert_eq!(paste_warning_lines("ls\r\n", false), 0);
        assert_eq!(paste_warning_lines("a\r\nb\r\n", false), 3);
        assert_eq!(paste_warning_lines("a\nb", true), 0);
        assert_eq!(run_input("a\r\nb\n", false), b"a\rb\r");
        assert_eq!(run_input("a\x1b", true), b"\x1b[200~a\x1b[201~\r");
    }

    #[test]
    fn wrapped_lines_copy_as_one() {
        let mut s = Screen::new(5, 3);
        s.feed(b"abcd efghi\r\nxy");
        // the line that ends at the last column before CRLF isn't wrapped
        assert!(s.lines[0].wrapped && !s.lines[1].wrapped && !s.lines[2].wrapped);
        assert_eq!(s.text((0, 0), (2, 2)), "abcd efghi\r\nxy");
        assert_eq!(s.text((0, 2), (1, 3)), "cd efg");
        // the history keeps the flag, and the wrapped line's blank tail
        s.feed(b"\r\n\r\n");
        assert_eq!((s.scrollback.len(), s.scrollback[0].len()), (2, 5));
        assert_eq!(s.text((0, 0), (1, 5)), "abcd efghi");
        // a wide char that doesn't fit leaves no space at the wrap
        let mut s = Screen::new(3, 2);
        s.feed("ab\u{4E2D}".as_bytes());
        assert_eq!(s.text((0, 0), (1, 2)), "ab\u{4E2D}");
    }

    #[test]
    fn wrap_flag_cleared() {
        // the next line erased from its start
        let mut s = Screen::new(5, 3);
        s.feed(b"abcdefg\x1b[2K");
        assert!(!s.lines[0].wrapped);
        let mut s = Screen::new(5, 3);
        s.feed(b"abcdefg\r\x1b[K");
        assert!(!s.lines[0].wrapped);
        // but not erased only from the cursor on
        let mut s = Screen::new(5, 3);
        s.feed(b"abcdefg\x1b[D\x1b[K");
        assert!(s.lines[0].wrapped);
        // a line inserted after it
        s.feed(b"\x1b[L");
        assert!(!s.lines[0].wrapped);
        // a width change; a height change keeps it
        let mut s = Screen::new(5, 3);
        s.feed(b"abcdefg");
        s.resize(5, 4);
        assert!(s.lines[0].wrapped);
        s.resize(8, 4);
        assert!(!s.lines[0].wrapped);
        // the history's last line doesn't go on in the alt screen
        let mut s = Screen::new(3, 2);
        s.feed(b"abcdefgh");
        assert!(s.scrollback[0].wrapped && s.wraps(0) && s.wraps(1));
        s.feed(b"\x1b[?1049h");
        assert!(!s.wraps(0));
        s.feed(b"\x1b[?1049l");
        assert!(s.wraps(0));
        // a whole-screen erase cuts it off the history
        s.feed(b"\x1b[2J");
        assert!(!s.wraps(0));
    }
}

#[cfg(test)]
mod replay {
    #[test]
    fn replay_capture() {
        let Ok(path) = std::env::var("REPLAY") else { return };
        let data = std::fs::read(path).unwrap();
        let mut s = super::Screen::new(107, 15);
        let i = data.windows(14).position(|w| w == b"git log --stat").unwrap_or(0);
        s.feed(&data[..i]);
        s.resize(122, 15);
        s.feed(&data[i..]);
        for (n, l) in s.lines.iter().enumerate() {
            println!("{n:2}|{}", l.iter().map(|c| c.ch).collect::<String>().trim_end());
        }
        println!("cursor {},{} scrollback {}", s.cx, s.cy, s.scrollback.len());
    }
}
