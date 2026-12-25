# Scuttle features in detail

The short version is in the [README](../README.md#what-it-does). Keys are listed under [Shortcuts](../README.md#shortcuts).

- [Terminal](#terminal)
- [Tabs, splits and windows](#tabs-splits-and-windows)
- [Agents panel](#agents-panel)
- [Files and documents](#files-and-documents)
- [Commands Claude can use](#commands-claude-can-use)
- [Sessions](#sessions)
- [Updates](#updates)
- [Resource use](#resource-use)

## Terminal

- ConPTY shell panes with full VT emulation (`alacritty_terminal`), truecolor and 5k lines of scrollback.
- **Select and copy:** drag, double-click a word or triple-click a line; selecting copies. Right-click pastes, and
  Ctrl+C / Ctrl+V work too.
- **Apps that use the mouse** (Claude Code, vim, htop…) get clicks, drags and the wheel. Hold Shift to select or
  right-click paste there instead.
- **Links:** hold Ctrl to see them underlined, Ctrl+click to open. Web links open in your browser, `.md` / `.html` files in
  the document viewer, other files in their default app. Both OSC 8 hyperlinks and plain `http(s)://` URLs work.
- Box-drawing and block characters are drawn procedurally, so lines and Claude's logo are seamless.
- **Killed shells come back:** when something outside Scuttle ends your shells (a Microsoft Store update of PowerShell
  closes every `pwsh`), they reopen in place and Claude conversations resume. `exit` still closes a pane.

## Tabs, splits and windows

Split panes side by side or stacked, drag the dividers, or zoom one pane. Whatever you move, the shell or Claude session
in it keeps running, and its subagent feeds move with it.

![One tab split into three shell panes](splits.png)

### Rearrange panes

Drag a pane's name tag (shown when a tab has several panes), or hold `Ctrl+Alt` and drag anywhere in a pane. It works across
windows too.

| Drop it on | Result |
|---|---|
| A side of another pane | Placed there |
| The middle of another pane | The two swap |
| The tab bar | A tab of its own |
| A tab | Joins that tab |
| Another window's title bar | Joins that window's tab |

Click a name tag for the same moves as a menu: **Move to new tab**, **Move to new window**, **Move to tab ▸**,
**Side by side ⇄ stacked**, **Swap with ▸** and **Close pane**.

### More windows

- Right-click a tab > **Move to new window** (or `Ctrl+Shift+M` on a lone pane) gives it its own full terminal window.
- **⇱ Back to main window**, `Ctrl+Shift+M` there, or just closing it puts the tab back. Closing never ends its sessions.
- The `⧉ N` button next to `+` lists these windows. They are saved with the layout and reopen after closing Scuttle or a
  reboot.

## Agents panel

Type `claude` in any pane. Scuttle launches Claude Code with hooks and a short system prompt describing the terminal;
nothing is written to your Claude settings.

![Agents panel with one subagent waiting for permission](agents.png)

- **A card per session and subagent:** an animated pixel critter (working, needs you, idle, done), its brief, current tool,
  elapsed time and tool-call count. Subagents sit in a row beneath the session that started them.
- **Live feeds:** every subagent gets a feed window in a strip under the parent pane.
- **Needs you:** a banner and tab highlight appear when a permission prompt is waiting. `Ctrl+Shift+J` jumps to it.
- **Git graph:** branches, merges, tags, HEAD and uncommitted changes, when the project is a git repo.
- **Choose what it shows:** the `⋯` button next to "Agents" (or right-click the panel) toggles counts, system stats, agent
  cards, git, files and notes. Hidden parts do no work, and the choice is remembered.

## Files and documents

![A rendered document, a code file and the folder view](documents.png)

### Folder view

The `Files` section of the agents panel shows the focused project's tree (repo root, else the shell's folder).

- Click a folder to expand it, or a file to view it. `target`, `node_modules`, `.git` and hidden entries are dimmed.
- Right-click a folder for `cd here` (into the focused shell), `Open in Explorer`, `Copy path` or `Show from here` (makes it
  the top). `⬆` goes up one folder.
- The lock button keeps the view where it is: **Lock for this tab** or **Lock everywhere**. **Follow the focused pane** unlocks.
- Expanded folders are checked for changes every 2 s while visible; collapsed or hidden, it does no IO.

### Document viewer

- `scut open notes.md`, or dropping a file on the window, shows rendered markdown beside your shell.
- `.html` files get a readable text preview plus a one-click "open in browser".
- ⧉ pops a document out into its own window; ⇲ Dock puts it back.
- Documents reload when the file changes, and relative links to other `.md` / `.html` files open in place.

### Code viewer

- Any other text file opens read-only in the same kind of pane, with line numbers and light syntax colouring for ~20 language
  families.
- Ctrl+F finds (Enter / Shift+Enter step through hits); select with the mouse and Ctrl+C to copy.
- It follows the file as it changes, so a log at its end stays there.
- Files over 5 MB open truncated; binary files are refused.

### Documents from the chat

When Claude or a subagent writes or edits a `.md` / `.html` file, a `📄 N` chip appears on its pane and card, highlighted while
some were never opened. Click it to pick one: `open` shows it beside the pane, `⧉` in its own window.

It keeps up to 20 files per chat, most recent first, and nothing opens on its own. Only files written with Claude's
Write / Edit tools are seen, not ones a shell command creates.

## Commands Claude can use

`scut` is on PATH inside the terminal, for Claude or for you:

| Command | What it does |
|---|---|
| `scut open <file>` | Show a file in a pane |
| `scut ctl run --name dev <cmd>` | Run a command in a side pane |
| `scut ctl split [h\|v] [cmd]` | Open another pane |
| `scut ctl notify "msg"` | Raise a notification |
| `scut ctl title "x"` | Rename the pane |

## Sessions

`scuttle.exe` is a window that attaches to a background daemon (`scuttle.exe --daemon`, started automatically). The daemon
owns every shell, so closing the window only *detaches*.

- **What comes back:** tabs, splits, screen, scrollback and the agent overview, including output produced meanwhile.
- **To end everything:** `Ctrl+Shift+Q` twice, or `scuttle.exe --kill-daemon`.
- **Security:** the daemon listens on 127.0.0.1 only, protected by a random token in `%LOCALAPPDATA%\scuttle\daemon.json`.

Limits:

- Old scrollback is not re-wrapped, and under a full-screen app only its screen is restored.
- `scut ctl` commands issued while detached are dropped.
- Only one window is attached at a time.

## Updates

Scuttle checks GitHub at start and every 6 hours (one `curl.exe` call; nothing runs in between). When there is a newer
release, **↑ Update** appears next to **Agents**. Clicking it installs the new version in place and restarts the window.

- **Sessions keep running,** even mid-task, unless the release changes the daemon protocol. Then the layout is saved, every
  pane comes back in its directory and each Claude chat is resumed (`claude --resume`).
- **If Claude is busy** when sessions must restart, you are asked first: update now, when idle, or cancel.
- **Only releases tagged on `master` are offered,** never drafts or pre-releases. GitHub's compare API must confirm it; if that
  check can't be made, nothing is offered.
- **The installer is verified** against the release's published `Scuttle-Setup.exe.sha256` before it runs.
- **If a newer build is already installed** (by another window, or a test installer), the button only offers to restart into it.

## Resource use

About 18 MB installed (the app is 8.4 MB; the rest is mostly the uninstaller) and about 0.2% CPU when idle.

Memory in version 0.4.7, on one Windows 11 PC:

| | Fresh, one pane | Busy, 5 panes with full scrollback |
|---|---|---|
| Window | ~45 MB | ~85 MB |
| Background process | ~3 MB | ~33 MB |

This is what Task Manager shows by default: memory only Scuttle is using. Other counts are higher:

- The stats strip shows memory *reserved* for the window and background process together: 69 MB fresh, 157 MB busy.
- Counting files shared with other apps, such as Windows libraries, the window alone is 99 MB fresh, 139 MB busy.

Your numbers depend on the graphics driver, window size and scrollback.

It renders with OpenGL rather than wgpu (which alone cost ~250 MB), with vsync off and frames paced by the app. The stats strip
in the agents panel shows live CPU (60 s graph), RAM, Scuttle's own memory and free disk.
