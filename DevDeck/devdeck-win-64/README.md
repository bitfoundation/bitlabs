# DevDeck

<img src="assets/devdeck.png" width="96" alt="DevDeck icon" align="right">

A native, ultra-light Windows Git client modeled on the VS Code **Source Control** view.
It is built for running many instances at the same time with almost no memory or CPU cost.

- **Stack:** Rust + raw Win32 + GDI (`windows-sys` is the only dependency). It has no runtime, no web view, no GPU context and no garbage collector.
- **Git:** runs `git.exe` (porcelain v2), so it respects your git config, hooks and Git Credential Manager.

## Measured footprint

Measured on the same demo repository, Windows 11:

| | DevDeck | Electron version |
|---|---|---|
| On disk | **2.4 MB** single `.exe` | ~357 MB (Electron runtime) + app |
| Processes per window | **1** | 4 |
| Private memory | **2.7 MB** | 253 MB |
| Working set | **16 MB** | 390 MB |
| CPU while idle (10 s) | **0 ms** | - |
| Repo with 5,000 changed files / 300 commits | 3.9 MB private, 0 ms idle CPU | - |

Why it stays light:
- File changes are detected with `ReadDirectoryChangesW` on a thread that sleeps in the kernel, so there is no polling. Changes are debounced into one `git status`.
- Status uses `GIT_OPTIONAL_LOCKS=0`, so a refresh never writes `.git/index`. That avoids refresh feedback loops and lock contention between instances.
- All lists and diffs are virtualized. Only visible rows are painted, with GDI into a single back buffer, and that buffer is released while the window is minimized.
- Git runs on background threads and mutating operations are serialized, so the UI thread never blocks.
- Timers run only while something is animating (a spinner or a toast), and one every 3 minutes while auto fetch is on.
- Build profile: `opt-level=3`, LTO, `panic=abort`, stripped. The manifest selects the SegmentHeap allocator.

## Build and run

```
cargo build --release
target\release\devdeck.exe [path\to\repo]
cargo test          # unit + integration tests (needs git on PATH)
```

Each window shows one repository. Run as many as you like (`Ctrl+Shift+N` opens a new window).

## Command line (like `code.exe`)

```
devdeck.exe [options] [paths...]

  .                  current folder (relative paths resolve against the current directory)
  C:\repo            a repository folder
  C:\repo\src        any folder inside a repository opens that repository
  C:\repo\.git       the .git folder opens its working tree
  C:\repo\a.txt      a file opens the repository and shows that file's diff
  C:\r1 C:\r2        each extra path opens in its own window

  -h, --help                  usage
  -v, --version               app and git versions
  -n, --new-window            accepted for compatibility
  --install-context-menu      add "Open with DevDeck" to the Explorer menu of folders, folder backgrounds, drives and files (current user)
  --uninstall-context-menu    remove them
```

Tip: add `target\release` to `PATH`, then run `devdeck .` inside any repository.
Quoting artifacts such as `"C:\repo\"` and `file:///` URLs are handled.

## Debug builds

`cargo build --release --features guard-alloc` uses a page-heap allocator: every allocation
ends against a no-access guard page, so any out-of-bounds read faults immediately. This is how
the startup crash (`DrawTextW` reading past non NUL-terminated strings) was found.

## Features

- **Changes view:** Merge / Staged / Changes groups shown as a list or a folder tree (*View as Tree* in the "..." menu, with compact folders and stage / unstage / discard per folder), git status colors and letters, hover actions (open the file in an editor tab, discard, stage, unstage; *Open with Default App* in the context menu opens it outside DevDeck), multi-select (Ctrl/Shift), collapsible groups and context menus. You can also reveal a file in Explorer, copy its path, and add it to .gitignore. *Git: Toggle Untracked Changes in Separate Group* lists untracked files in their own Untracked Changes group (Commit All, Stage All and Discard All then leave them out, like VS Code). Conflicts show their kind (Both Modified, Deleted By Us, Added By Them...).
- **Commit box:** multi-line, `Ctrl+Enter` to commit. The Commit button has a dropdown (Amend, Commit All, Commit & Push, Commit & Sync). It turns into **Sync Changes N↓ M↑** or **Publish Branch** when relevant, or **Continue** during a rebase. Push (and Commit & Push) of a branch that has no remote branch asks to publish it; **Always** there publishes from then on without asking. The questions that remember an answer (publishing a branch, Sync's "OK, Don't Show Again", and the smart commit prompt's Always / Never) are asked again after *Git: Ask Before Publishing Branches Again*, *Git: Ask Before Syncing Again* and *Git: Ask About Smart Commit Again* in the Command Palette. Smart commit prompt and undo last commit are included, and the merge message is prefilled during a merge. `Up` / `Down` at the start / end of the box bring back earlier commit messages (50 per repository, in `%APPDATA%\DevDeck\commits`); what you typed comes back after the newest one. The dropdown also has Commit (Signed Off), Commit All (Signed Off), Commit (No Verify) and Commit Empty. During a rebase the message of the commit being replayed is prefilled. *Git: Toggle Commit Input Validation* warns when the subject line is over 50 characters or another line over 72; *Git: Toggle Branch Protection (main, master)* asks before committing to main or master (commit to a new branch, or anyway); *Git: Toggle Auto Fetch* fetches every 3 minutes.
- **Diff viewer:** side-by-side or inline, full file or collapsed to the changes, and F7 / Shift+F7 (or the arrow buttons at the top right) to move between changes. Long lines scroll sideways with the horizontal scroll bar at the bottom (drag its thumb or click beside it), the mouse wheel with Shift, or a touchpad, unless word wrap is on.
  - **Stage / Unstage / Revert Block** buttons appear on hover.
  - Select lines (click, Shift+click or drag) and stage, unstage or revert just those lines. This uses `git apply --cached` with patches built per line.
  - Select text on either side (drag, Shift+click, double-click for a word, `Ctrl+A` for the whole side) and copy it with `Ctrl+C`; each side is selected on its own, like the two editors of VS Code's diff view.
  - Changed lines highlight the words that changed, like VS Code. *Ignore Trim Whitespace* (in the "..." menu and the Command Palette) hides changes of leading / trailing whitespace; staging lines is turned off while it is on.
  - With the diff collapsed to the changes, a "N hidden lines" row stands for each unchanged region: click it to show those lines.
  - The scroll bar marks deleted (left) and added (right) lines.
- **Merge conflicts:** conflicting files open with highlighted blocks and Accept Current / Incoming / Both links. The arrow buttons at the top right (or F7 / Shift+F7) go to the next / previous conflict, and the scroll bar marks each conflict's current and incoming change. You can also accept all of ours or all of theirs, then mark the file resolved (in the view's context menu too). Like the diff viewer, the view selects and copies text (drag, double / triple-click, line numbers, `Ctrl+A`, `Ctrl+C`) and `Ctrl+click` follows links.
- **Graph:** commit graph drawn with VS Code's swimlane algorithm, with branch, upstream and tag badges and infinite scroll. The branch filter button in the header picks Auto (the current branch and its upstream), All, or one branch, remote branch or tag. The search button (*Git: Search Graph...*) finds commits by message, author or commit ID and lists them without lanes; *Clear* or `Esc` returns to the graph. When the branch is behind or ahead of its upstream, dashed **Incoming Changes** / **Outgoing Changes** nodes show what a pull or push would bring; click one to see its files and diffs. Click the GRAPH header to collapse or expand the section. Opening a commit shows its files, then each file's diff.
- **Branches view:** a BRANCHES section below the Graph lists local branches (current one checked, with upstream and ahead/behind counts), remote branches grouped by remote, and tags. Groups collapse, the section collapses and resizes, and double-click or Enter checks out. Right-click a branch to checkout (or detached), create a branch or tag from it, merge it into the current branch, rebase onto it, push / publish, pull or fast-forward from its upstream, set or unset the upstream, rename (`F2`), delete or force delete, delete a remote branch, push or delete a tag, and copy its name or commit ID. Right-click a group to create branches or tags, fetch / prune / remove a remote, or collapse and expand all. The trash button in the section header (or right-clicking the Local group or the header) deletes all local branches whose remote branch is gone in one go, with a force delete offer for the ones that aren't fully merged. Branches, remote branches and tags are multi-selectable (`Ctrl+click`, `Shift+click`, `Shift+arrows`, `Ctrl+A`); right-click the selection to merge them all into the current branch, push them or unset their upstreams, delete them (with a force delete option, and a force delete offer for the ones that aren't fully merged), delete remote branches, push or delete tags, or copy their names or commit IDs. `Del` deletes the selection. Branches, tags and commits can be compared with the current branch, the working tree or any ref (*Compare with...*, also *Git: Compare References...*), which lists the changed files with read-only diffs, and a tag can be deleted on the remote.
- **Commit context menu:** checkout (detached or branch), create branch, create tag, cherry-pick, revert, merge, delete branch or tag, copy SHA or message. Also compare with the current branch, the working tree or any ref, and delete a tag on the remote.
- **Branches and remotes:** checkout picker (branches / remote branches / tags, plus create new, create from, detached), with Stash & Checkout / Migrate / Force when local changes are in the way. Also create, rename, delete (or delete all branches with gone remotes), merge, rebase, abort/continue, fetch (prune/all), pull (rebase), push (force with lease), push tags, sync, publish, add/remove remote.
- **Stash:** stash, include untracked, staged only, apply, pop, drop, and view (as a commit).
- **Tags, clone, init, configure user.**
- **Integrated terminal** (``Ctrl+` ``): the panel has OUTPUT and TERMINAL tabs, like VS Code.
  - Runs on Windows ConPTY (the API VS Code and Windows Terminal use) with a built-in VT/xterm emulator: 16, 256 and true-color, bold, dim, underline, inverse, the alternate screen (pagers, vim), scroll regions, bracketed paste, application cursor keys and the window title.
  - Profiles are detected automatically: PowerShell 7, Windows PowerShell, Command Prompt, Git Bash and WSL. Pick one from the dropdown or with *Terminal: Select Default Profile*.
  - Each new terminal (and agent session) gets the user's and the system's environment variables as they are now, like Windows Terminal, so a `PATH` or other variable changed by an installer or updater after DevDeck started applies without restarting it. Variables set by the shell DevDeck was started from, and the folders it added to `PATH`, are kept.
  - Starts in the repository folder, with 3,000 lines of scrollback (wheel or Shift+PgUp/PgDn).
  - Mouse selection (double-click selects a word). `Ctrl+C` copies the selection, otherwise it sends ^C. `Ctrl+V` / `Shift+Insert` paste, and right-click copies or pastes like Windows Terminal.
  - Find (`Ctrl+F`, *Terminal: Focus Find*): searches the scrollback and screen (wrapped lines joined) with Match Case / Whole Word / Regular Expression (`Alt+C` / `Alt+W` / `Alt+R`), highlights every match with an "N of M" count and scroll-bar marks; `Enter` / `Shift+F3` go to the match above, `Shift+Enter` / `F3` below, `Escape` closes.
  - Mouse support for full-screen apps (tmux, vim `mouse=a`, htop, mc): when an app turns on mouse tracking, clicks, drags and the wheel go to it; hold `Shift` to select text or scroll the history.
  - OSC 8 hyperlinks (`ls --hyperlink`, `gh`, `delta`) are `Ctrl+click`able like other links, and relative paths are resolved from the shell's current folder when it reports it (OSC 7, VS Code's OSC 633, Windows Terminal's OSC 9;9 from oh-my-posh).
  - Pasting several lines into a shell without bracketed paste asks first: *Paste*, *Paste as One Line*, or *Paste, Don't Ask Again* (*Terminal: Ask Before Pasting Multiple Lines Again* brings it back).
  - *Terminal: Run Selected Text In Active Terminal* (Command Palette, editor right-click menu) runs the editor's selection or current line in the panel's terminal.
  - Multiple terminals, like VS Code: `+` (or ``Ctrl+Alt+` ``) opens another one, and with two or more a tab list appears on the right of the panel (click to switch, trash icon to kill, right-click to rename or kill). `Ctrl+PageDown` / `Ctrl+PageUp` switch between them, and terminals in the background keep running.
  - Terminals in editor tabs, like VS Code's *Terminal in Editor Area*: *Terminal: Create New Terminal in Editor Area* (in the terminal dropdown, the terminal tab list's right-click menu or the Command Palette) opens one as an editor tab next to your diffs and files, and *Move into Editor Area* / *Move Terminal into Panel* (terminal tab list, tab right-click menu or the Command Palette) move a running terminal between the panel and the editor area without restarting it. Closing a terminal tab kills that terminal, after asking while its shell or coding agent still runs (like VS Code's `terminal.integrated.confirmOnKill`). In an editor terminal `Ctrl+PageDown` / `Ctrl+PageUp` and `Ctrl+Tab` switch editor tabs and `Ctrl+W` / `Ctrl+F4` close it, like any other tab.
  - ``Ctrl+Shift+` `` is the editor area's ``Ctrl+` ``: it opens a terminal tab, or brings back and focuses the one you used last. Pressed again while that terminal has focus, it returns to the tab you were on before (or to the side bar), so one key flips between your file or diff and a terminal.
  - The activity bar has a button for each coding agent below the Command Palette button (a starburst for Claude Code, a `>_` prompt for Codex, a cube for Cursor Agent): click one to start a new session of that agent in a new editor tab, the same as its *New Session* shortcut, or, when it is not installed, to get its install command and download page.
  - **Claude Code** (when the Claude Code CLI is installed): `Ctrl+Shift+A` (*Claude Code: New Session*, also in the terminal dropdown) always opens a new `claude` session in a new editor tab in the repository folder. *Claude Code: Open* (Command Palette) brings back and focuses the session that is already running, or starts one. Found on PATH, in `%USERPROFILE%\.local\bin` (native installer), in WinGet's Links folder or as npm's `claude.cmd`; the commands are hidden from the Command Palette when it is not installed. It is a regular terminal, so it can move to the panel, and a key press after `/exit` starts it again.
  - **Codex** (when the OpenAI Codex CLI is installed): `Ctrl+Shift+O` (*Codex: New Session*, also in the terminal dropdown) opens a new `codex` session in a new editor tab, and *Codex: Open* brings back the running one, the same way as Claude Code. Found as `codex.exe` on PATH, in `%USERPROFILE%\.local\bin` or WinGet's Links folder, or as npm's `codex.cmd` (`npm i -g @openai/codex`). `Shift+Enter` inserts a newline in its prompt too.
  - **Cursor Agent** (when the Cursor CLI is installed, for Cursor subscriptions): `Ctrl+Shift+U` (*Cursor Agent: New Session*, also in the terminal dropdown) opens a new `cursor-agent` session in a new editor tab, and *Cursor Agent: Open* brings back the running one, the same way as Claude Code. Found as `cursor-agent.exe` / `cursor-agent.cmd` on PATH or in `%LOCALAPPDATA%\cursor-agent` (where Cursor's installer puts it), `%USERPROFILE%\.local\bin` or WinGet's Links folder, or as npm's `cursor-agent.cmd`. Sign in once with `/login` in the session (or `cursor-agent login`).
  - When the shortcut is used and the CLI is not installed, a notification shows its install command (`winget install -e --id Anthropic.ClaudeCode` / `winget install -e --id OpenAI.Codex`, or Cursor's PowerShell script `irm 'https://cursor.com/install?win32=true' | iex`) and its download page: *Run in Terminal* runs the command in a new terminal, *Copy Command* / *Copy Link* (or a click on the command box) copy them, and a click on the link opens the page. The notification stays while the mouse is over it.
  - Kill / clear / rename terminal. It is restored on startup if it was open, and pressing any key after the shell exits restarts it.
  - Panel size: the maximize button in the panel header (or `Ctrl+Shift+M`) toggles between the normal size and a maximized mode, and the "..." button (or right-clicking the header) picks the mode: Normal, Full Width (spans under the side bar too), Full Height (fills the main area) or Full Screen (covers everything but the status bar). The last maximized mode is remembered.
  - Started lazily: no shell process exists until you open the terminal. With it open and idle the app still uses 0 ms CPU and about 2.7 MB of private memory; the shell's own memory is separate (cmd ~6 MB, bash ~8 MB, Windows PowerShell ~80 MB).
- **Explorer and file editor:** the Explorer view (top icon of the activity bar, or `Ctrl+Shift+E`) shows the repository's folder tree with git status colors and letters, folders that contain changes marked with a dot, and ignored files dimmed. Click a folder to expand it; click a file to open it in a tab (double-click or Enter keeps the tab and moves the keyboard focus to the editor). A folder without a Git repository opens too (from the command line, *Open Folder* or Explorer's *Open with DevDeck*): the Explorer, the editor and the terminal work on it, Source Control offers *Initialize Repository*, and a repository created in it (for example `git init` in the terminal) is picked up by itself. A repository that Git refuses to use because another user owns it ("dubious ownership", common on USB drives and shared folders) says so, with the `git config --global --add safe.directory` command that trusts it. Right-click for Open, Open Changes, Open with Default App, Reveal in File Explorer, Open in Integrated Terminal (a new terminal in the folder, or in the folder that holds the file), Copy Path and Copy Relative Path. Folders that only hold one folder show as one row (`src/a/b`). The active tab's file is revealed and selected. Typing letters jumps to the next row whose name starts with them. Cut / Copy / Paste (`Ctrl+X` / `Ctrl+C` / `Ctrl+V`, or right-click) move and copy files and folders (a copy next to the original gets 'name copy.ext'), and dragging a row onto a folder moves it there after asking (`Ctrl` held copies). Multi-select (`Ctrl+click` toggles a row, `Shift+click` or `Shift+↑ ↓` selects a range, `Ctrl+A` selects all, `Esc` clears) lets Cut / Copy / Paste, Delete, drag and drop, Copy Path and Copy Relative Path act on all the selected files and folders, and `Enter` opens the selected files. *Find in Folder...* (`Shift+Alt+F`) searches only that folder. *Rename* selects the name without its extension.
- **Repositories of the open folder:** like VS Code, the folder opened stays open (Explorer, Search, Go to File, editor tabs and terminals work on it) while Source Control works on its repository: the one the folder is in, which may be in a parent folder, else the first one in its subfolders. Repositories are found in parent folders and up to 3 levels down in subfolders (`node_modules`, `target`, `bin` and `obj` aren't searched; a `.git` file of a submodule or linked worktree counts). When there are several, the Changes header ("CHANGES • NAME ▾") and *Git: Switch Repository...* (also in the "..." menu) switch between them; the previous repository's change and commit tabs close, file tabs stay. A *Repositories* section above Changes lists them with their branch, change count and incoming / outgoing commits (read in the background when files change and when the window is activated, at most every 5 seconds, and on `F5`); a click makes one active. The Explorer shows the active repository's decorations and ignored files wherever it is. *Git: Refresh* (`F5`) searches again.
- **Line commands and editing extras,** like VS Code: move, copy, delete and comment lines, go to bracket with matching bracket highlight, cursor undo (see the Keyboard table); clicking the line ending or encoding in the status bar changes it or reopens / saves the file with another encoding; optional trim trailing whitespace and final newline on save (*Files: Toggle Trim Trailing Whitespace on Save*, *Files: Toggle Insert Final Newline on Save*); wrapped lines continue at their indentation, and `Home` / `End` go to the start / end of the wrapped row first; files with old Mac (CR) line endings open as lines; a file changed on disk reloads as an undo step, so `Ctrl+Z` brings back the previous text.
- **Quick diff in the editor:** marks next to the line numbers (and on the scroll bar) show the lines added, changed or deleted compared with the index. Click a mark for Stage Change / Revert Change, or move between changes with Alt+F5 / Shift+Alt+F5.
- **Search: Find in Files** (`Ctrl+Shift+F`, also from a terminal, or the search icon of the activity bar) and **Replace in Files** (`Ctrl+Shift+H`), like VS Code's Search view: The "..." button shows **files to include** / **files to exclude**: comma-separated globs (`*`, `**`, `?`, `[a-z]`, `{a,b}`; a folder name matches everything under it, `./` is relative to the folder). Results follow files that change on disk or are edited in a tab, searching only those files again, and dismissed matches stay dismissed.
  - Searches the open folder's files as you type (tracked and untracked files, not ignored ones; binary files and files over 16 MB are skipped) on background threads, with the find widget's engine: **Match Case** (`Alt+C`), **Match Whole Word** (`Alt+W`) and **Use Regular Expression** (`Alt+R`, the same JavaScript syntax). Files with unsaved changes are searched as they are in their tab. `Ctrl+Shift+F` starts with the editor's selection (one line) or the word at the caret.
  - Results show as a list: each file with its match count, and under it the matching lines with the match highlighted (at most 20000 matches). **View as Tree** (the title bar button, the results' right-click menu or *Search: Toggle View as Tree / List*, remembered) groups the files in a folder tree instead, with compact folders and the match count of each folder. Click a match to open it in the preview tab with the match selected (double-click or `Enter` keeps the tab and moves the keyboard to the editor); click a file or folder to fold or unfold it. In the list `Up` / `Down` move, `Left` / `Right` fold and unfold (`Left` on a folded row goes to its folder or file), `Space` opens, `Del` dismisses a match, a file or a folder, and `Up` on the first row (or `Down` / `Tab` from the search box the other way) moves between the box and the results. The title bar has Refresh, Clear Search Results, View as Tree / List and Collapse / Expand All; right-click a result for Open, Replace, Dismiss and Copy (Path).
  - **Replace:** the chevron left of the search box (or `Ctrl+Shift+H`) shows the replace box, with **Preserve Case** (`Alt+P`). The results then show each match struck through next to its replacement. **Replace All** (the button next to the replace box, or `Ctrl+Alt+Enter`) asks first, then replaces every match still in the results; a folder's, a file's or a match's replace button (on hover) replaces just those. Files open in a tab are changed in the tab, as one undo step, and saved when they had no unsaved changes (a tab with unsaved changes keeps them unsaved); other files are rewritten on disk with their encoding and line endings kept. Regular expressions take `$1`, `$&`, `\n`, `\u`... in the replacement like the find widget.
- **Go to File** (`Ctrl+P` or `Ctrl+E`, also from a terminal, or the search button in the Explorer title bar), like VS Code's Quick Open:
  - Fuzzy matching: `qo` finds `quickopen.rs` and `srcui` finds `src/ui.rs`. Matches in the file name rank above matches only in the folder path, and whole words, word starts (after `/`, `_`, `-`, `.` or a camelCase change) and consecutive letters rank higher. The matched letters are highlighted. Several words (`src main`) must all match. A query with `/` or `\` matches the path.
  - **Recently opened** files are listed first, most recent at the top, both with an empty query and among the matches. They are remembered per folder in `%APPDATA%\DevDeck\history`. Changed files keep their git status color.
  - `name:line` or `name:line:column` (for example `app.rs:120`) opens the file at that line. `:line` (or *Go to Line/Column...*, `Ctrl+G`) goes to a line in the active file. Typing `>` switches to the Command Palette.
  - It lists tracked and untracked files that aren't ignored, leaving out deleted files and submodules. In a folder without a repository it lists every file outside hidden folders and `node_modules`. The list is built on a background thread, and the last one is kept, so the picker opens at once and updates when the new list arrives.
  - Pressing `Ctrl+P` again while it is open selects the next file, and releasing `Ctrl` opens it. So `Ctrl+P`, `P` switches back to the previous file. `Ctrl+Shift+P` switches to the Command Palette, and `Ctrl+P` in the palette switches back. The picked file opens in a kept-open tab with the keyboard in it, and the Explorer reveals it when it is shown.
  - **File operations:** *New File...* and *New Folder...* (title bar buttons or right-click) create an entry in the selected folder (or next to the selected file); like VS Code, a name such as `src/util/a.rs` creates the folders in between. *Rename...* (`F2`) renames a file or folder, and open tabs follow it. *Delete* (`Del`) moves it to the Recycle Bin after a confirmation. Names are checked for characters and names Windows doesn't allow.
  - **Editing:** files open in an editor with line numbers, a caret and selection (mouse, Shift+arrows, double-click selects a word), Ctrl+arrows by word, smart Home, Tab / Shift+Tab to indent or outdent lines (the indentation style is detected from the file), auto-indent on Enter, cut / copy / paste (the whole line without a selection), undo / redo and a context menu. `Ctrl+S` saves, keeping the file's encoding (UTF-8 with or without BOM, UTF-16 LE / BE) and line endings (CRLF / LF); *File: Save All* and *File: Revert File* are in the Command Palette. The status bar shows the caret position, the encoding and the line endings.
  - **Unsaved changes:** a modified tab shows a dot instead of its close button. Closing it, closing several tabs, opening another folder or closing the window asks to save, discard or cancel. A clean file reloads when it changes on disk; a modified one is never replaced, and saving it asks before overwriting changes made outside DevDeck.
  - Binary files and files over 16 MB show a message instead; files that aren't valid UTF-8 / UTF-16 are shown read-only, since saving them would change bytes you didn't edit.
- **Word wrap** (off by default) in the file editor, read-only files and diffs: lines longer than the view continue on the next rows, cut after spaces and punctuation like VS Code, so nothing needs scrolling sideways (without it, the editor and the diff have a horizontal scroll bar for long lines). In a side-by-side diff each side wraps on its own and a row is as tall as its longer side. The caret, selection, Up / Down / Page Up / Page Down (by visual row), clicks, find highlights and the scroll bar marks follow the wrapped rows. Toggle it with *Word Wrap* in the editor's and the diff's context menu, *View: Toggle Word Wrap* in the Command Palette or `Alt+Z`; the setting is remembered.
- **Find and Replace** (`Ctrl+F` / `Ctrl+H` in a file), like VS Code's find widget:
  - The widget opens at the top right of the file, seeded with the selected text (one line) or the word at the caret. Every match is highlighted as you type, the current one stands out, the scroll bar marks where the matches are, and the widget shows "3 of 17" (or "No results"). Up to 19,999 matches are counted and highlighted, like VS Code; the next / previous match keeps working past that.
  - `Enter` / `Shift+Enter` (or `F3` / `Shift+F3`, also from the editor, or the arrow buttons) go to the next / previous match, wrapping around. `Ctrl+F3` / `Ctrl+Shift+F3` search for the selection or the word at the caret without opening the widget. `Up` / `Down` in the find box bring back earlier searches. `Escape` closes it.
  - Options, as toggles in the box or with `Alt` (also while the editor has the keyboard): **Match Case** (`Alt+C`), **Match Whole Word** (`Alt+W`), **Use Regular Expression** (`Alt+R`) and **Find in Selection** (`Alt+L`, searches the selected lines or the caret's line). A query with line breaks (pasted) matches across lines.
  - **Replace** (`Enter` in the replace box, `Ctrl+Shift+1` or the button) replaces the selected match and goes to the next one; **Replace All** (`Ctrl+Alt+Enter` or the button) replaces every match (in the selection with Find in Selection) as one edit, so one `Ctrl+Z` undoes it. **Preserve Case** (`Alt+P`) keeps the case of each match (`FOO` → `BAR`, `Foo` → `Bar`, also per part of `foo-bar` / `foo_bar`). The chevron on the left (or `Ctrl+H`) shows or hides the replace box; read-only files only find.
  - Regular expressions use the JavaScript syntax VS Code uses: `.`, classes (`[a-z]`, `[^...]`, `\d \w \s` and their negations), anchors (`^ $ \b \B`), groups (`(...)`, `(?:...)`, `(?<name>...)`), alternation, greedy and lazy quantifiers (`* + ? {n,m}` and `*?`...), escapes (`\n \t \xHH \uHHHH \u{...} \cX`, and surrogate pairs such as `😀`). A pattern with `\n`, `\r` or `\W` can match across lines (`\r\n` matches any line break), like VS Code. The replacement takes `$1`...`$99`, `$&` (or `$0`), `$$`, `\n`, `\t` and the case changes `\u \l \U \L` of the next group. Backreferences, lookaround and Unicode property escapes (`\p{...}`) aren't supported, and a pattern is limited to 256 groups (the reason shows under the find box, as for any invalid pattern). The engine is a small Pike VM built in, so any pattern runs in linear time and no regex library adds to the size of the app.
- **Links:** URLs and file paths in the terminal, the editor, diffs and the Output panel are links, like VS Code. Hold `Ctrl` to underline the one under the pointer and `Ctrl+click` it to follow it: `http(s)`, `ftp`, `mailto` and `www.` links open in the browser or mail app; a file of the open folder opens in an editor tab, at its line and column for `path:line[:col]` (compilers, `grep -n`) or `path(line,col)` (MSBuild); a folder of the open folder is revealed in the Explorer view; other folders open in File Explorer, and other files open in their default app only when they are documents, images or media (text, PDF, HTML, pictures, audio and video), while anything else is only selected in File Explorer, so a Ctrl+click never runs a program or script. Relative paths are looked up from the terminal's start folder, the edited file's folder and the open folder (also without git's `a/` / `b/` prefix), and only paths that exist become links. Network paths (`\\server\share`) are not links: looking them up would wait on the network and send your credentials to the server they name.
- **Editor tabs:** diffs, files and commits open in tabs, like VS Code. The tabs sit in the window's title bar, which DevDeck draws itself since it has no menu bar: the app icon and window title on the left, the tabs and the active view's actions over the editor, and the minimize / maximize / close buttons on the right. Dragging the free space moves the window, double-clicking it maximizes, right-clicking it opens the window menu, and the maximize button keeps the Windows 11 snap layouts. A single click opens a preview tab (italic title) that the next click replaces; double-clicking the file or commit, double-clicking the tab, or *Keep Open* pins it so it stays. Opening something that already has a tab switches to it. Close a tab with its × button, a middle click, `Ctrl+W` or `Ctrl+F4`, and all of them with `Ctrl+Shift+W`; right-click a tab for Close, Close Others, Close to the Right, Close All, Keep Open, Pin, Reveal in Explorer (shows the Explorer with the tab's file selected in it; `Alt+Shift+R` for the active tab), Copy Path and Copy Relative Path. Drag a tab to move it along the strip. A pinned tab (*Pin* in its menu, or *View: Pin Editor*) moves to the left with the other pinned tabs and shows a pin instead of the × (click the pin to unpin it); Close Others, Close to the Right, Close All, `Ctrl+W` and a middle click leave it open. Background tabs of working tree changes are refreshed when you switch back to them. *View: Reopen Closed Editor* (`Ctrl+Shift+T`) reopens the last closed file, diff or commit where it was, with its scroll position and caret. `Ctrl+Tab` / `Ctrl+Shift+Tab` list the tabs in most recently used order: hold `Ctrl` and press `Tab` (`Shift+Tab`) to move, release `Ctrl` to open, so a quick `Ctrl+Tab` flips between the last two tabs. `Ctrl+PageDown` / `Ctrl+PageUp` go to the next / previous tab in the strip.
- **Split editor (editor groups):** like VS Code, the editor area splits into groups side by side, each with its own tabs (in the title bar above it), active tab and scroll position, so two or more files, diffs, commits or terminals show at once. *View: Split Editor* (`Ctrl+\`) or *Split Right* / *Split Left* in a tab's right-click menu moves the tab into a new group beside it; dragging a tab onto another group's tabs or area moves it there, and onto the left or right quarter of a group's area splits it into a new group on that side (the drop target is outlined while dragging). *Move into Left / Right Group* (`Ctrl+Alt+Left` / `Ctrl+Alt+Right`) moves the active tab to the neighboring group, creating one when there is none. Click a group (or `Ctrl+1` to `Ctrl+4`, also from a terminal, or *View: Focus Next / Previous Editor Group*) to make it the active one: files, diffs and terminals open in it, and a file already open in another group is shown there instead of opening twice. Drag the line between two groups to resize them (double-click it, or *View: Reset Editor Group Sizes*, to size them evenly). Closing a group's last tab closes the group (`Ctrl+W` in an empty group too); *View: Close Editor Group* and *View: Join All Editor Groups* close or merge them, and `Ctrl+Shift+W` closes the tabs of every group. A terminal in a group fits that group's width.
- **Workbench:** command palette (`Ctrl+Shift+P`; the 10 commands you ran from it last are listed first, under "recently used"), quick pick and input overlays, dialogs, toasts with "Open Git Log", an Output panel with every git command, and a status bar showing branch, sync and in-progress state. Dark and light themes (the title bar, window border and popup menus follow the theme), a side bar that can sit on the left or the right (*View: Toggle Primary Side Bar Position*, or right-click the activity bar) and can be hidden to give the diff more room (`Ctrl+B`, or click the Source Control icon in the activity bar), per-monitor DPI, and a recent folders list. The status bar shows the version (click it for *About*). Menus and the Command Palette show the keyboard shortcut of each item that has one, the mouse pointer turns into a hand over anything clickable, and hovering a button, tab, file, commit, branch or status bar item shows a tooltip that says what it is or does (with its shortcut).

## Keyboard

| Key | Action |
|---|---|
| `Ctrl+Shift+P` / `F1` | Command palette |
| `Ctrl+Enter` | Commit (`Ctrl+Shift+Enter` commits all); in the editor, insert a line below (above with Shift) |
| `Ctrl+Shift+G` | Show Source Control and focus the commit message |
| `F5` | Refresh |
| `F7` / `Shift+F7` | Next / previous change (next / previous conflict in a file with merge conflicts) |
| `Alt+F5` / `Shift+Alt+F5` (editor) | Show next / previous change (quick diff) |
| `Tab` / `Shift+Tab` | Cycle focus: commit box, Changes, Graph, Branches, editor (Search view: its boxes, the results, the editor; backwards with Shift) |
| `F6` / `Shift+F6` | Focus the next / previous part: side bar, editor area, terminal panel (also from a terminal) |
| `Alt+←` / `Alt+→`, mouse back / forward buttons | Go back / forward through the tabs and places shown (a caret jump of more than 10 lines is a place) |
| `Ctrl+=` / `Ctrl+-` / `Ctrl+0`, `Ctrl+wheel` | Zoom in / out / reset (also from a terminal; remembered) |
| `Shift+F10` / Menu key | Context menu of the selected row, at the caret in the editor, or on the selected diff row |
| `↑ ↓ Enter Space` | Navigate and open in lists (Enter on a branch checks it out) |
| `PageUp` / `PageDown` (lists) | Move by the rows in view |
| Typing letters (lists) | Go to the next row whose name starts with them (Explorer, Changes, Branches, Search results) |
| `← →` (changes tree, branches) | Collapse / expand folder or group, or go to the parent |
| `F2` (branches) | Rename branch |
| `Shift+↑ ↓`, `Ctrl+A`, `Ctrl+Space`, `Esc` (branches) | Extend the selection, select all, toggle the focused ref, keep only the focused ref |
| `Del` (branches) | Delete the selected branches, remote branches or tags |
| `S` / `U` (diff) | Stage / unstage selected lines |
| `Ctrl+C` (diff) | Copy selected lines |
| `Backspace` (diff) | Back to commit |
| `Del` (changes) | Discard |
| `Esc` (changes) | Keep only the focused file of a multi-selection |
| `Ctrl+B` | Toggle side bar (also from a terminal) |
| `Ctrl+Shift+E` | Show Explorer (also from a terminal) |
| `F2` / `Del` (Explorer) | Rename / delete the selected file or folder (`Del`: all the selected ones, to the Recycle Bin; `Shift+Del`: permanently) |
| `Ctrl+click` / `Shift+click`, `Shift+↑ ↓`, `Ctrl+Space`, `Ctrl+A` (Explorer) | Multi-select files and folders |
| `Ctrl+P` / `Ctrl+E` | Go to file (`name:line` jumps to a line; `Ctrl+P` again selects the next file, and releasing `Ctrl` opens it) |
| `Ctrl+G` | Go to line / column in the active file |
| `Ctrl+F` / `Ctrl+H` | Find / replace in the active file |
| `Ctrl+Shift+F` / `Ctrl+Shift+H` | Search / replace in files (also from a terminal) |
| `F3` / `Shift+F3`, `Enter` / `Shift+Enter` (find box) | Next / previous match |
| `Ctrl+F3` / `Ctrl+Shift+F3` | Next / previous match of the selection (or the word at the caret) |
| `Alt+C` / `Alt+W` / `Alt+R` / `Alt+L` / `Alt+P` | Find options: match case, whole word, regular expression, find in selection, preserve case |
| `Enter` (replace box) / `Ctrl+Shift+1` | Replace |
| `Ctrl+Alt+Enter` | Replace all |
| `Alt+Z` | Toggle word wrap |
| `Alt+Shift+R` | Reveal the active file in the Explorer |
| `Ctrl+click` (terminal, editor, diff, Output) | Follow the URL or file path under the pointer |
| `Ctrl+S` | Save the file in the active tab |
| `Ctrl+Z` / `Ctrl+Y` (`Ctrl+Shift+Z`) | Undo / redo in the editor |
| `Ctrl+X` / `Ctrl+C` / `Ctrl+V`, `Ctrl+A` | Cut / copy / paste, select all in the editor |
| `Tab` / `Shift+Tab` (editor) | Indent / outdent |
| `Alt+↑ ↓` / `Shift+Alt+↑ ↓` (editor) | Move / copy the selected lines up or down |
| `Ctrl+Shift+K`, `Ctrl+L` (editor) | Delete line, expand the selection to whole lines |
| `Ctrl+/` / `Shift+Alt+A` (editor) | Toggle line / block comment |
| `Ctrl+]` / `Ctrl+[` (editor) | Indent / outdent line |
| `Ctrl+Shift+\` (editor) | Go to the matching bracket |
| `Ctrl+U` (editor) | Cursor undo |
| `Insert` (editor) | Toggle overtype mode (`OVR` in the status bar): typing and pasting replace the text after the caret |
| `↑` / `↓` (commit box, at its start / end) | Previous / next commit message |
| `Ctrl+←` / `Ctrl+→` (with `Shift`: select), `Ctrl+Backspace` / `Ctrl+Del` (text boxes) | Move / delete by words, like the editor, in the commit box, the find, replace and Search boxes, the quick pick and input boxes, and the terminal's find box |
| `Ctrl+Z` / `Ctrl+Y` (`Ctrl+Shift+Z`) (text boxes) | Undo / redo, typing grouped by words |
| `Ctrl+Enter` (find, replace and Search boxes) | New line in the query (shown as `↵`); pasting several lines keeps them all |
| `Esc` (graph) | Clear the graph search |
| `Ctrl+X` / `Ctrl+C` / `Ctrl+V` (Explorer) | Cut / copy / paste files and folders |
| `Shift+Alt+F` (Explorer) | Find in folder |
| `Ctrl+W` / `Ctrl+F4` | Close editor tab |
| `Ctrl+Shift+W` | Close all editor tabs, in every group (pinned tabs stay) |
| `Ctrl+Tab` / `Ctrl+Shift+Tab` | Switch editor tabs in most recently used order (hold `Ctrl`, `Tab` moves, release opens) |
| `Ctrl+PageDown` / `Ctrl+PageUp` | Next / previous editor tab |
| `Ctrl+Shift+T` | Reopen closed editor |
| `Ctrl+\` | Split editor: move the active tab into a new group on the right |
| `Ctrl+Alt+Left` / `Ctrl+Alt+Right` | Move the active tab into the left / right editor group |
| `Ctrl+1` ... `Ctrl+4` | Focus the first ... fourth editor group (also from a terminal) |
| `Ctrl+O` / `Ctrl+R` / `Ctrl+Shift+N` | Open folder / recent / new window |
| `Ctrl+J` | Toggle Output |
| ``Ctrl+` `` | Toggle integrated terminal |
| `Ctrl+F` (terminal) | Find in the terminal |
| `Ctrl+Home` / `Ctrl+End`, `Ctrl+Alt+PageUp` / `Ctrl+Alt+PageDown` (terminal) | Scroll to the top / bottom, a line up / down (`Shift+PageUp` / `Shift+PageDown`: a page) |
| `Enter` / `Shift+Enter`, `Shift+F3` / `F3` (terminal find) | Previous (up) / next (down) match |
| `Ctrl+Shift+M` | Toggle maximized panel |
| ``Ctrl+Alt+` `` | New terminal |
| ``Ctrl+Shift+` `` | Toggle terminal in the editor area |
| `Ctrl+PageDown` / `Ctrl+PageUp` (terminal) | Next / previous terminal |
| `Ctrl+Shift+A` | New Claude Code session in a new tab (when installed); in it, `Shift+Enter` inserts a newline and `Shift+Tab` cycles modes |
| `Ctrl+Shift+O` | New Codex session in a new tab (when installed); in it, `Shift+Enter` inserts a newline |
| `Ctrl+Shift+U` | New Cursor Agent session in a new tab (when installed) |
| `Ctrl+Shift+C` | External terminal in repo |

Settings (theme, layout, side bar position, word wrap, zoom, recent folders) are stored in `%APPDATA%\DevDeck\settings.ini`. Settings from the app's previous name, GitGui (`%APPDATA%\GitGui`), are copied over on the first start.

## Source layout

```
src/main.rs      window, message loop, re-entrancy-safe dispatch, edit subclasses
src/textbox.rs   text boxes (EDIT controls): word moves / deletes, double-click words, undo / redo, multi-line queries
src/nav.rs       Go Back / Forward, zoom, overtype mode, Tab / F6 focus order
src/app.rs       state, background jobs, all git commands
src/ui.rs        layout, GDI painting, hit testing, mouse/keyboard, menus
src/branches.rs  Branches view rows and branch actions / context menus
src/scm.rs       commit box extras: message history, input validation, auto fetch, untracked group, branch protection
src/git.rs       git process runner + porcelain/log/refs parsers
src/diff.rs      unified diff parser, side-by-side rows, line-level patch builder, conflicts
src/diffui.rs    diff viewer extras: word-level changes, Ignore Trim Whitespace, collapsed regions, scroll bar marks
src/quickdiff.rs quick diff of the editor: gutter marks, stage / revert change, next / previous change
src/graph.rs     swimlane graph layout
src/history.rs   Graph search, branch filter, incoming / outgoing changes, compare references
src/term.rs      ConPTY backend + VT/xterm emulator
src/term_ui.rs   terminals in the panel and editor tabs: input, selection, painting
src/term_find.rs find in the terminal
src/tabs.rs      editor tabs (preview / pinned, open, switch, close)
src/explorer.rs  Explorer view (folder tree), file operations (new, rename, delete), loading files
src/quickopen.rs Quick Open: Go to File (file list, ranking, recently opened), Go to Line
src/repos.rs     repositories of the open folder: discovery (parent folders, subfolders), folder / repository paths, Switch Repository
src/fuzzy.rs     fuzzy matcher (fzf-style scoring, match positions for highlighting)
src/editor.rs    text editor for files: caret, selection, undo / redo, clipboard, encodings, saving
src/editlines.rs line commands: move / copy / delete / comment lines, brackets, cursor undo, EOL and encoding pickers
src/find.rs      Find / Replace widget and its search engine (plain text, multi-line, regex Pike VM)
src/search.rs    Search view: find / replace in files (background search, results tree)
src/glob.rs      glob patterns of the Search view's include / exclude boxes
src/wrap.rs      word wrap: where lines break, visual rows of file views and diffs
src/cli.rs       command line parsing / path resolution
src/env.rs       environment variables changed since start (new PATH folders) for new terminals
src/watch.rs     ReadDirectoryChangesW watcher
src/win.rs       Win32/GDI helpers (fonts, drawing, menus, clipboard, dark mode)
src/theme.rs     Dark/Light Modern colors
src/settings.rs  settings file
src/tests.rs     integration tests against real temporary repositories
build.rs         embeds the manifest, the icon and the version info (writes a .res, no resource compiler)
assets/          app icon (devdeck.ico), its 256 px PNG and make_icon.py that draws it (Pillow)
```
