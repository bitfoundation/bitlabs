# Changelog

## Unreleased

## 0.30.0

### Repositories of the open folder

- Like VS Code, the open folder stays open while Source Control works on its repository, which may be in a parent
  folder or in a subfolder. The Explorer, Search, Go to File, editor tabs and terminals work on the folder; the
  Changes, Branches and Graph views on the repository. Opening a subfolder of a repository opened the repository's
  root instead, and repositories in subfolders weren't found.
- The repositories are found in the folder's parent folders and in its subfolders, up to 3 levels down
  (`node_modules`, `target`, `bin` and `obj` aren't searched). A folder without a repository of its own works on the
  first one found in its subfolders.
- *Git: Switch Repository...* (Command Palette, the "..." menu, or a click on the Changes header when there are
  several) makes another of them the active one; the tabs of the previous one (changes, commits) close, file tabs
  stay.
- A *Repositories* section above Changes (VS Code's Source Control Repositories view) lists the repositories when
  there are several: each with its branch, its number of changes and its incoming / outgoing commits; the active one
  is selected, a click makes another one active, and a last row opens the others when there are more than 6. The
  states are read in the background (4 `git status` at a time) when files of the folder change and when the window
  is activated (at most every 5 seconds), and on `F5`. *Git: Switch Repository...* shows them too.
- The Explorer shows the git decorations and the ignored files of a repository in a parent folder or a subfolder;
  the quick diff markers of the editor and *Open Changes* of the Explorer work with it too.
- The recent folders list the folder that was opened (it was the repository's root), and the window title names the
  folder, with the repository's name before the branch when it is in another folder.
- *Git: Refresh* (`F5`) searches for repositories again.

### Merge conflicts and read-only files

- The view of a file with merge conflicts (and every read-only file view: a file that isn't valid UTF-8 / UTF-16)
  selects and copies text like the diff viewer: dragging selects, `Shift+click` extends, a double-click selects a
  word and a triple-click or a click on a line number selects the line; `Ctrl+C` / `Ctrl+Insert` copy the selection,
  `Ctrl+A` selects all and `Escape` clears it. The status bar shows how much is selected. It could select nothing.
- Its context menu has *Copy*, *Select All*, *Go to Next / Previous Conflict*, *Accept All Current (Ours)*,
  *Accept All Incoming (Theirs)*, *Stage Changes (Mark Resolved)* and *Open File* (it only had *Find*, *Word Wrap*
  and *Run Selected Text*); `Shift+F10` and the Menu key open it (they did nothing there).
- Its conflicts are marked on the scroll bar like a diff's changes: the current change on the left, the incoming one
  on the right.
- `Ctrl+click` follows links and file paths in it, as in the editor and the diff viewer (it did nothing).
- *Find* (`Ctrl+F`) starts with its one-line selection, like the editor.
- *Go to Line* (`Ctrl+G`) scrolled to the wrong line below a conflict (each conflict's action row was not counted).
- The selection and the conflict `F7` went to last stay when the view reloads with the same text (a file with merge
  conflicts reloads on every status refresh).
- The stage button's tooltip in it reads *Stage Changes (Mark Resolved)*.

## 0.29.0

### Text boxes

- The commit box, the find / replace and Search boxes, the quick pick and input boxes and the terminal's find box
  move and delete by words like the editor (VS Code's word separators): `Ctrl+Left` / `Ctrl+Right`, with `Shift` to
  select in either direction, `Ctrl+Backspace` (was ignored) and `Ctrl+Delete` (deleted to the end of the line).
  A double-click selects the word under the pointer without the spaces after it.
- Undo / redo of every edit in these boxes: `Ctrl+Z`, `Ctrl+Y` and `Ctrl+Shift+Z`, typing grouped by words (the
  boxes kept one undo step, which `Ctrl+Z` toggled, and had no redo).
- The terminal's find box has a real selection: `Shift` with the arrows, `Home` / `End` and `Ctrl+Left` /
  `Ctrl+Right`, `Left` / `Right` on a selection go to its start / end, clicking puts the caret under the pointer
  (`Shift+click` extends, dragging selects, a double-click selects a word), and `Ctrl+C` / `Ctrl+X` /
  `Ctrl+Insert` / `Shift+Delete` copy or cut the selected part; `Shift+Insert` pastes.
- Multi-line queries in the find, replace and Search boxes, like VS Code: pasting several lines keeps them all (the
  boxes kept only the first line), `Ctrl+Enter` starts a new line, a line break shows as `↵`, and copying gives the
  line breaks back.
- `Tab` in the find box with Replace hidden goes back to the editor (it did nothing).

### Navigation, zoom and focus

- Go Back / Go Forward (`Alt+Left` / `Alt+Right`, the mouse's back and forward buttons, the keyboard's browser keys):
  through the tabs shown and, within a file, caret jumps of more than 10 lines. A closed file or change opens again.
- Zoom the window: `Ctrl+=` / `Ctrl+-` / `Ctrl+0` (also on the number pad), `Ctrl+wheel`, and *View: Zoom In / Zoom
  Out / Reset Zoom*. The level is remembered.
- `Tab` / `Shift+Tab` also visit the commit box and the Search view's boxes, and leave the commit box (it typed a tab
  char); `Shift+Tab` from the Search results goes back to its boxes.
- `F6` / `Shift+F6` (*View: Focus Next / Previous Part*) move the keyboard between the side bar, the editor area and
  the terminal panel.

### Lists, editor and mouse

- `Shift+F10` and the Menu key open the editor's context menu at the caret and the diff viewer's on the selected
  row (they did nothing there).
- `PageUp` / `PageDown` in the side-bar lists move by the rows in view instead of 10.
- Type to navigate in the Changes, Branches and Search lists, like the Explorer.
- `Esc` in Changes keeps only the focused file of a multi-selection.
- `Shift+Delete` in the Explorer deletes the selected files and folders permanently after a confirmation, like
  VS Code (it moved them to the Recycle Bin like `Delete`).
- Clicking a line number in the editor selects the line (`Shift+click` extends the selection by lines).
- A triple click selects a line in the terminal and in the diff viewer.
- The mouse wheel scrolls by the Windows setting's lines per notch (or a page), in the lists, editor, diff and
  terminal.
- The wheel over the tabs scrolls the tab strip, so tabs that don't fit can be reached with the mouse.
- Overtype mode in the editor (`Insert`, *Toggle Overtype/Insert Mode*): typed and pasted text replaces the text
  after the caret, shown by a block caret and `OVR` in the status bar.
- The terminal scrolls to the top / bottom with `Ctrl+Home` / `Ctrl+End` and by a line with `Ctrl+Alt+PageUp` /
  `Ctrl+Alt+PageDown`, like VS Code (a full-screen app still gets these keys).

### Terminal and coding agents

- New terminals and Claude Code / Codex / Cursor Agent sessions get the environment variables as they are now,
  like Windows Terminal: a variable that an installer or updater changed after DevDeck started (such as the Codex
  installer putting its folder first on the user `PATH`) no longer needs a restart of DevDeck. Codex updated by its
  own installer kept starting the old WinGet copy until then. Variables set by the shell DevDeck was started from,
  and the folders it added to `PATH`, stay.

## 0.28.0

### Split editor

- Editor groups, like VS Code: the editor area splits into groups side by side, each with its own tabs in the title
  bar above it, so two or more tabs show at once. *View: Split Editor* (`Ctrl+\`), *Split Right* / *Split Left* in
  a tab's menu, or dragging a tab onto the left / right quarter of a group moves it into a new group; dragging it onto
  another group moves it there. *Move into Left / Right Group* (`Ctrl+Alt+Left` / `Ctrl+Alt+Right`), *Focus First
  ... Fourth Editor Group* (`Ctrl+1` ... `Ctrl+4`), *Focus Next / Previous Editor Group*, *Close Editor Group*,
  *Join All Editor Groups* and *Reset Editor Group Sizes*. The line between two groups resizes them (double-click
  sizes them evenly). A tab is shown in one group at a time; closing a group's last tab closes the group.

## 0.27.0

### Explorer

- Multi-select: `Ctrl+click` toggles a row, `Shift+click` / `Shift+↑ ↓` selects a range from the anchor, `Ctrl+↑ ↓`
  moves the focus and `Ctrl+Space` toggles the focused row, `Ctrl+A` selects all and `Esc` clears. Cut / Copy /
  Paste, Delete (one confirmation listing them), drag and drop, Copy Path and Copy Relative Path act on all the
  selected files and folders, and `Enter` opens the selected files. Pasted or moved items stay selected.

## 0.26.0

### Search

- **View as Tree** (title bar button, right-click menu or *Search: Toggle View as Tree / List*, remembered): the
  results grouped in a folder tree with compact folders and the match count of each folder. A folder can be folded,
  dismissed or replaced in (`Left` on a folded row goes to its folder or file).

## 0.25.0

New features from the latest VS Code, picked for a light app.

### Source Control

- Commit message history: `Up` / `Down` at the start / end of the commit box bring back the last 50 messages of the
  repository.
- The commit box is prefilled with the message of the commit a stopped rebase replays.
- Commit (Signed Off), Commit All (Signed Off), Commit (No Verify) and Commit Empty.
- *Git: Toggle Commit Input Validation*: warns when the subject is over 50 characters or a line over 72.
- *Git: Toggle Auto Fetch*: fetches every 3 minutes while the window isn't minimized.
- *Git: Toggle Untracked Changes in Separate Group*, with Stage / Discard All Untracked Changes.
- *Git: Toggle Branch Protection (main, master)*: asks before committing to a protected branch.
- Merge conflicts show their kind (Both Modified, Added By Us, Deleted By Them...) and VS Code's letters.

### Diff viewer and quick diff

- Changed lines highlight the words that changed (VS Code's inner changes).
- *Diff: Toggle Ignore Trim Whitespace* (Command Palette and the "..." menu).
- Collapsed unchanged regions show as "N hidden lines" rows that open with a click.
- Change marks on the scroll bar (deleted lines left, added lines right).
- Quick diff in the editor: marks in the gutter and on the scroll bar for lines added, changed or deleted against the
  index, with Stage Change, Revert Change and Show Next / Previous Change (`Alt+F5` / `Shift+Alt+F5`).

### Editor

- Move / Copy Line Up / Down (`Alt+↑↓`, `Shift+Alt+↑↓`), Delete Line (`Ctrl+Shift+K`), Expand Line Selection
  (`Ctrl+L`), Toggle Line / Block Comment (`Ctrl+/`, `Shift+Alt+A`), Indent / Outdent Line (`Ctrl+]` / `Ctrl+[`), Go to
  Bracket (`Ctrl+Shift+\`) with matching bracket highlight, Cursor Undo (`Ctrl+U`), Trim Trailing Whitespace.
- *Files: Toggle Trim Trailing Whitespace on Save* and *Files: Toggle Insert Final Newline on Save* (off by default).
- Status bar: click the line ending to change it (undoable), or the encoding to reopen or save the file with another
  encoding.
- Wrapped lines continue at the line's indentation, and `Home` / `End` go to the start / end of the wrapped row first.
- `Ctrl+Left` / `Ctrl+Right` skip a single separator between words, and words follow VS Code's word separators (also
  for whole-word find and double-click).
- A file changed on disk reloads as an undo step, so `Ctrl+Z` brings back the previous text.
- Files with old Mac (CR) line endings open as separate lines; Replace in Files keeps those line endings.
- Typing and scrolling in very long lines (minified files) is fast with word wrap on or off.

### Terminal

- Find (`Ctrl+F`) in the scrollback and screen, with match case, whole word, regular expressions, "N of M" and
  highlights, like VS Code's terminal find.
- Mouse reporting (DECSET 1000/1002/1003 with SGR 1006, 1005, 1015) for tmux, vim and htop; `Shift`+drag still selects.
- OSC 8 hyperlinks are `Ctrl+click`able, with the same safety rules as other links.
- The shell's current folder (OSC 7, OSC 633;P;Cwd, OSC 9;9) is tracked and used to resolve relative links.
- Multi-line paste warning when the shell has no bracketed paste (VS Code's `enableMultiLinePasteWarning` "auto").
- *Terminal: Run Selected Text In Active Terminal*, from the Command Palette and the editor context menu.

### Graph and branches

- Search by commit message, author or commit ID (*Git: Search Graph...*).
- The Auto / All button picks the branches to show: Auto, All, or one branch, remote branch or tag.
- Incoming Changes / Outgoing Changes nodes, like VS Code, open the files changed on the upstream or on the branch since
  the merge base.
- Compare with Current Branch / Working Tree / ... in the Branches view and the Graph, and *Git: Compare References...*.
- Delete Remote Tag in the tag menus.
- `--install-context-menu` (and `install.bat`) also add "Open with DevDeck" for drives and files (a file opens its
  repository with that file's diff).
- Fixed: *Set Upstream Branch...* picked a local branch named like the remote branch (`origin/x`) instead of the remote
  branch.

### Workbench

- Reopen Closed Editor (`Ctrl+Shift+T`) and a most recently used editor switcher on `Ctrl+Tab` / `Ctrl+Shift+Tab`.
- Search: "files to include" / "files to exclude" glob boxes, and results that update as files change or are edited.
- Explorer: compact folders, auto-reveal of the active file, type to navigate, cut / copy / paste and drag-and-drop
  move, *Find in Folder...* (`Shift+Alt+F`), and rename preselects the name without its extension.

### Fixes from a review of every feature against the latest VS Code

#### Data loss

- Staging, unstaging or reverting some lines of a replaced block (one row of `a b` -> `A B`) put the lines in the
  wrong order (`b A` instead of `A b`), in the index or, for Revert, in the file itself. Each deleted line and the
  added line beside it are now kept together, as in VS Code.
- Staging or reverting lines of a file that isn't UTF-8 (Latin-1, Windows-1252) wrote U+FFFD bytes into the index or
  the file. The file's own bytes are now kept.
- Discarding a moved file added with `git add -N` (shown as a rename) emptied it for good. It now goes to the Recycle
  Bin and the file it was moved from comes back.
- *Accept All Current / Incoming* on a file with conflicts dropped the other side's changes that had merged cleanly,
  and staged the file at once. Like VS Code, it now resolves each conflict block and keeps the rest of the merge.
- Replace in Files: after a single replace, the matches you had dismissed came back (and Replace All then replaced
  them), and replacing in a file changed since the search could replace the wrong matches. Dismissed matches now stay
  dismissed, and a file whose matches no longer fit the results is left alone with a message to refresh. A clean tab
  whose file changed on disk is no longer edited with its old text.
- Renaming `a.rs` to `A.rs` in a case-sensitive folder (made by WSL) replaced another file named `A.rs`.
- Ctrl+W (also "delete word" in many prompts) and Close All killed a running terminal tab, such as a coding agent
  session, without asking. Like VS Code, closing a terminal tab whose process runs asks first.

#### Security

- Network paths written with mixed slashes (`\/host/share`, `/\host\share`), device and verbatim paths were looked up
  when holding Ctrl over them, freezing the window and sending your credentials to that server. They are no longer
  links.

#### Source Control

- Discarding a submodule change did nothing and reported success; the submodule is now reset to the recorded commit.
- Staging (Mark Resolved) a file deleted on one side and changed on the other kept it without asking. Like VS Code,
  you now pick *Keep Our / Their Version* or *Delete File*.
- Commit All with nothing to commit showed "Git: On branch main"; it now says there are no changes to commit.
- Commit All during a rebase now stages the changes before continuing.
- *Publish Branch* is no longer offered in a repository without commits, where it failed.
- A repository inside the folder (untracked) showed as a row without a name; its discard prompt now says that the
  repository and its history are deleted.

#### Diff and merge

- Switching between inline and side-by-side kept the text selection on other lines, so Ctrl+C copied the wrong text.
- Copying a selection in the inline view included the deleted lines; like VS Code, only the new text is copied.
- Opening a binary, empty or rename-only file of a commit did nothing; it now says why there is no diff.
- The Stage / Unstage / Revert Block buttons were missing when the block's first line was scrolled away.

#### Branches and Graph

- A tag and a branch with the same name: checking out the tag, creating a branch or a tag from either, and merging
  from the Graph used the other ref.
- Push and Fast-Forward of a branch that tracks a local branch (`git branch --track loc main`) failed.
- A failed Fast-Forward of a branch that isn't checked out showed a push error.
- Cloning a local path ending with `\` cloned into the chosen folder itself.
- Commit messages were garbled when `i18n.logOutputEncoding` isn't UTF-8.

#### Editor and find

- A regular expression that can match empty (`.*`, `a*`) matched again, empty, at the end of each line: Replace All
  with `.*` -> `"$&"` gave `"abc"""`, and match counts were doubled.
- A regular expression with a lone `\r` matched everywhere; it now matches only a stray carriage return.
- *Find in Selection* didn't follow edits, undo or redo made while the widget was open.
- Tab / Shift+Tab on several lines move the indentation to the next / previous tab stop, also for mixed tabs and
  spaces, and rebuild it in the file's indentation style, like VS Code.
- Ctrl+Backspace / Ctrl+Delete next to a run of whitespace delete just the whitespace, like VS Code.
- Up / Down with a selection start from its start / end, like VS Code.

#### Terminal and links

- URLs lost their query string (`?code=...`) when opened or hovered.
- A long URL or path that the terminal wrapped over two lines is copied and opened as one.
- `grep -n` / `git grep -n` output whose match starts the line (`src/a.rs:12:fn`) is a link.
- Combining accents (`e` + U+0301) were dropped, and some emoji (🟢, 🟥, 🀄) took one cell instead of two, which shifted
  the rest of the line.

#### Workbench

- Closing the active tab activates the most recently used tab, not the one to its right
  (`workbench.editor.focusRecentEditorAfterClose`).
- Quick Open lists recently opened files that are gitignored (such as `.env`), so `Ctrl+P`, `P` switches back to them.
- Deleting files with unsaved changes in the Explorer says so in the confirmation.
- A settings change was lost when writing the settings file failed once (for example while antivirus held it).

## 0.24.0

- Push and Commit & Push of a branch without a remote branch: the question whether to publish it has an **Always**
  button, which publishes from then on without asking.
- Command Palette: *Git: Ask Before Publishing Branches Again*, *Git: Ask Before Syncing Again* and *Git: Ask About
  Smart Commit Again* bring back the questions whose answer was remembered (Always, Never, OK, Don't Show Again).

Fixes from a full review of the app.

### Crashes and data loss

- Opening a folder without a repository after a repository left the old Source Control rows behind, and pressing an
  arrow key, Enter or Space in Source Control then closed the app. Everything of the previous repository is now
  cleared, and its background loads (status, history) no longer land in the new folder.
- Replace All with a plain-text query that spans lines (such as two line breaks, to remove blank lines) could find
  overlapping matches and close the app. Matches no longer overlap.
- Discarding a file added with `git add -N` (intent to add) emptied it for good. It is now handled like an untracked
  file: taken out of the index and moved to the Recycle Bin.
- Cut (`Ctrl+X`) removed the text even when another program kept the clipboard open, and a later paste went to the
  wrong place. The clipboard is tried a few times, and the text is only removed once it is on the clipboard.
- *File: Revert File* could be lost by typing before the file was read again, and that also turned off the check for
  changes made outside DevDeck before saving. The file is now read at once.
- Replace in Files rewrote the line endings of every line of a file with mixed line endings. Each line now keeps its own.
- A UTF-32 file was opened as editable UTF-16, and editing it corrupted it. It is now shown as a binary file.
- Accept Current / Incoming / Both did nothing, silently, in conflicting files that aren't UTF-8. They now work byte for
  byte.
- Deleting a file permanently reported success for a path that did not exist.
- A regular expression with many groups could use gigabytes of memory; patterns are limited to 256 groups.

### Security

- `Ctrl+click` on a path outside the open folder could run a program or script: a trailing dot (`x.bat.`) hid the
  extension, and file types such as `.sh` (Git Bash) weren't known. Only documents, images and media now open in their
  default app; anything else is selected in File Explorer.
- Holding `Ctrl` over a network path (`\\server\share\...`) froze the window while Windows looked it up, and sent your
  credentials to that server. Network paths are no longer links.

### Terminal

- The end of the shell or coding agent (`exit`, `/exit`) was never noticed: no exit message, no restart on a key press,
  and the agent shortcuts focused the dead session instead of starting a new one.
- Resizing the panel moved the selection and the scrolled view when lines went into the history.
- Shrinking the panel while a full-screen program (vim, a pager) ran lost lines of the history.
- Small mouse wheel and touchpad scrolls did nothing.
- Control characters inside escape sequences, `ESC ESC`, scroll regions past the last row, the `CSI ?6n` cursor report
  and very long sequences are handled like xterm.

### Git

- The notification of a failed command showed the wrong line (a CRLF warning while staging, "Cloning into..." for a
  failed clone) instead of the error.
- Pull and Sync failed as a whole when a tag was moved on the remote; they now pull without replacing the local tag.
  A push refused by a server hook or a protected branch shows the server's reason instead of suggesting to pull first.
- A repository owned by another user ("dubious ownership") was shown as "Not a Git repository" with an Initialize offer
  that couldn't help. It now says why and shows the `safe.directory` command that trusts it.
- Push, Publish, Merge, Rebase and deleting remote branches failed or picked the wrong ref when a tag had the same name
  as the branch, or a local branch was named like a remote one (`origin/x`). Pushes now use full ref names, and merges
  and rebases do when the short name is ambiguous (merge messages keep the short name otherwise).
- Add to .gitignore of a file at the top of the repository also ignored files of the same name in every folder.
- A submodule opened as the folder, and a linked worktree, didn't refresh after commits, checkouts or new branches made
  in the terminal.

### Find and Search

- Next / previous match and Replace got stuck on empty matches (`^`, `$`, `\b`) in an editable file.
- Whole Word with a regular expression could take seconds or minutes on long words.
- `😀` (a surrogate pair) matched "uu"; `\p{...}` and `\k<...>` matched literal text instead of being
  reported as unsupported. `\cX` is now supported.
- The Search view said "only the first ones are shown" when no match was left out.

### Editor and views

- `Tab` with part of a line selected left to right inserted the wrong number of spaces.
- Up / Down went to the wrong column after toggling word wrap.
- Renaming or deleting a file in the Explorer missed its tab while the file was loading or showing a message.
- `COM¹`, `COM²`, `COM³` and `LPT¹`..`LPT³` were accepted as file names, though Windows reserves them.
- The diff line selection stayed on the same row numbers after the diff changed (after staging lines, or in compact
  mode), so `S` / `U` / Revert could act on lines that weren't selected. It is now kept only when the diff is the same.
- Text with wide characters (CJK, emoji) in diffs and read-only files was drawn out of step with the selection, clicks
  and links.

### Window

- *Reveal in File Explorer* on a file in Source Control opened the Desktop instead of the file's folder (the path had
  git's `/` separators, which File Explorer doesn't understand), and *Open with Default App* and *Copy Path* used them
  too. A deleted file now opens its folder.
- `Ctrl+Alt+Enter` (Replace All) ran Commit when the find or search box didn't have the keyboard.
- The notification under the mouse could still go away when another one was removed.
- A diff scrolled sideways stayed scrolled after its lines got shorter than the view, with no scroll bar to come back.
- A drag (side bar size, tab, selection) went on after another window took the mouse, for example a credential prompt.
- Right-clicking behind a dialog or picker opened menus whose actions replaced it.
- A long commit message in a Full Width panel layout covered the panel.
- The pointer showed an arrow instead of a hand when `Ctrl` was pressed over a link.
- Graph: `Space`, `Page Up` and `Page Down` work; Changes: `Left` / `Right` collapse and expand the groups.
- Removing a recent folder in one window was undone by another window, and the recently opened files were lost when
  Windows signed out or shut down.

Earlier versions (0.1.0 to 0.23.0) are recorded in the git history of this folder.
