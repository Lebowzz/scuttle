<p align="center"><img src="assets/icon.png" width="96" alt="Scuttle"></p>

# Scuttle

**A fast, tiny Windows terminal built for [Claude Code](https://claude.com/claude-code).**
Tabs and splits like tmux, sessions that survive closing the window, and a live, animated overview of your Claude
session and every subagent it spawns, with the project's git graph underneath.

<p align="center"><a href="https://github.com/Lebowzz/scuttle/releases/latest/download/Scuttle-Setup.exe"><img src="docs/download.svg" width="340" alt="Download Scuttle-Setup.exe for Windows"></a></p>
<p align="center"><sub>Windows 10 (1809) or newer · <a href="#install">Install steps</a> · <a href="https://github.com/Lebowzz/scuttle/releases">All versions</a></sub></p>

<p align="center"><img src="docs/screenshot.png" alt="Scuttle: a shell pane, a Claude session with two subagents, and the git graph" width="900"></p>
<p align="center"><sub>A demo session with synthetic Claude events, in a scratch git repo. The UI is the real thing.</sub></p>

## Install

1. **[Download Scuttle-Setup.exe](https://github.com/Lebowzz/scuttle/releases/latest/download/Scuttle-Setup.exe)**.
2. Double-click it. If Windows says "Windows protected your PC", click *More info*, then *Run anyway*
   ([why?](#why-windows-warns-you)).
3. Open **Scuttle** from the Start Menu. Right-click its taskbar icon and choose *Pin to taskbar* to keep it there.

That one file is all you need: no cloning, no *Code > Download ZIP*, no Rust. The folders above are the source code.

It installs for your user only (no admin rights, nothing system-wide) into `%LOCALAPPDATA%\Programs\Scuttle`, adds a
Start Menu shortcut, and shows up under *Settings > Apps* so you can uninstall it normally.
You need Windows 10 (1809) or newer, and [Claude Code](https://claude.com/claude-code) installed if you want the agent
features (the terminal works without it).

Silent install and uninstall: `Scuttle-Setup.exe /S` and `"%LOCALAPPDATA%\Programs\Scuttle\uninstall.exe" /uninstall /S`.

### Why Windows warns you

The installer is not code-signed yet, so Windows SmartScreen does not recognise it. If you would rather not trust a
binary, every release lists the file's SHA-256, and the whole thing builds from this repo: see
[Build from source](#build-from-source).

## Why

- **Made for Claude Code.** Open a pane, type `claude`. Scuttle tells Claude it is inside Scuttle and how to use it, and
  nothing is written to your own Claude settings.
- **See your agents.** An animated pixel critter per session and per subagent (working, needs you, idle, done), what each
  is doing, the current tool, time and tool-call counts, laid out as an org chart.
- **Sessions survive.** A small background daemon owns your shells. Close the window, reopen it, and your tabs, splits,
  scrollback and running Claude sessions are right where you left them.
- **Light.** About 6 MB on disk and roughly 100 MB of RAM for the window.

## Sessions survive the window

`scuttle.exe` is a window that attaches to a background daemon (`scuttle.exe --daemon`, started automatically).
The daemon owns every shell and a terminal emulator per pane. Closing the window only *detaches*: shells and Claude
sessions keep running, output produced meanwhile is kept, and the next window restores tabs, splits, screen,
scrollback and the agent overview. `Ctrl+Shift+Q` (twice) ends everything; `scuttle.exe --kill-daemon` does too.
The daemon listens on 127.0.0.1 only, protected by a random token in `%LOCALAPPDATA%\scuttle\daemon.json`.
Limits: restore is a screen snapshot (no re-wrapping of old scrollback; under a full-screen app only its screen is
restored); `scut ctl` commands issued while detached are dropped; only one window is attached at a time.

## Updates

Scuttle checks GitHub for a newer release at start and every 6 hours (one `curl.exe` call; nothing runs in
between). When there is one, a small **↑ Update** button appears next to **Agents**. Clicking it installs the
new version in place and restarts the window, which re-attaches to the running daemon: tabs, shells and Claude
sessions keep running, even mid-task. Only if a release changes the daemon protocol do sessions restart: the
layout is saved, every pane comes back in its directory and each Claude chat is resumed (`claude --resume`). If
Claude is busy at that moment you are asked first (update now, when idle, or cancel).
Only releases tagged on `master` are offered (pre-releases and drafts never are; GitHub's compare API must confirm
master contains the tag's commit, and if that check can't be made nothing is offered). The installer is only run if
it matches the release's published `Scuttle-Setup.exe.sha256`. If a newer build is already installed on disk (by
another window, or a test installer you ran from `sit`), the button only offers to restart into it.

## Footprint

Release build: ~6 MB exe; window ~95 MB RAM at idle (~110 MB after 20k lines and several panes), session daemon
~20-30 MB, ~0.2% CPU idle. It renders with OpenGL (not wgpu: that alone cost ~250 MB), with vsync off and frames paced by
the app, and release builds use LTO + strip. Scrollback is 5k lines per pane. A slim stats strip in the agents panel
shows live CPU (60 s graph), RAM, scuttle's own memory and free disk.

## What it does

- **Terminal:** ConPTY shell panes, full VT emulation (`alacritty_terminal`), truecolor, 5k-line scrollback,
  mouse selection (drag / double-click word / triple-click line), copy on select, right-click paste, Ctrl+C / Ctrl+V, scrolled-back indicator.
  Apps that turn on mouse reporting (Claude Code, vim, htop…) get clicks, drags and the wheel; hold Shift to select
  or right-click paste there instead. Ctrl+click opens links (OSC 8 hyperlinks and plain `http(s)://` URLs; hold Ctrl
  to see them underlined): web links in your browser, `.md` / `.html` files in the document viewer, other files in
  their default app.
  Box-drawing and block characters are drawn procedurally so lines and Claude's logo are seamless.
- **Multiplexer:** tabs, side-by-side and stacked splits with draggable dividers, pane zoom, pane name tags.
  Click a pane's name tag (shown when a tab has several panes) for its menu: **Move to new tab**, **Move to new
  window**, or **Move to tab ▸** another tab (also a tab in its own window, so panes move both ways). The shell or
  Claude session keeps running untouched; its subagent feeds move with it.
- **Rearrange panes:** drag a pane's name tag, or hold `Ctrl+Alt` and drag anywhere in a pane, onto a side of
  another pane to put it there, or onto its middle to swap the two; this works across windows too. Drop it on the
  tab bar for a tab of its own, on a tab to join it, or on another window's title bar to join that window's tab.
  Holding `Ctrl+Alt` marks every pane with "drag to move", so you see it was picked up. The pane menu also has **Side by side ⇄
  stacked**, **Swap with ▸** and **Close pane** (`Ctrl+W`; the rest of the tab stays).
- **More windows:** right-click a tab > **Move to new window** (or `Ctrl+Shift+M` on a lone pane) gives it its own
  OS window: a full terminal (typing, mouse, scrolling, selection, shortcuts, Claude state). **⇱ Back to main
  window** in that window, `Ctrl+Shift+M` there, or just closing it puts the tab back in the main window: closing
  never ends its sessions. The `⧉ N` button next to `+` lists these windows. They are saved with the layout, so
  they reopen in place after closing Scuttle or a reboot.
- **Shells that get killed come back:** when something outside Scuttle ends your shells (a Microsoft Store update of
  PowerShell closes every `pwsh`), they reopen in place and Claude conversations resume. `exit` still closes a pane.
- **Document viewer:** `scut open notes.md` (or drop a file on the window) shows rendered markdown in a pane
  beside your shell; `.html` files get a readable text preview plus a one-click "open in browser". The ⧉ button
  pops a document out into its own window (⇲ Dock puts it back). Documents reload when the file changes, and
  relative links to other `.md` / `.html` files open in place.
- **Code viewer:** any other text file (`.rs`, `.py`, `.ts`, `.json`, `.toml`, `.ps1`, `.log`, `.txt`, extension-less…) opens
  read-only in the same kind of pane, through `scut open`, a drop or the folder view: line numbers, light syntax colouring
  (a tiny built-in tokenizer: keywords, strings, comments, numbers for ~20 language families), horizontal scrolling,
  Ctrl+F find (Enter / Shift+Enter step through hits), mouse selection + Ctrl+C. Only the visible lines are laid out;
  files over 5 MB open truncated, binary files are refused. It follows the file as it changes (a log at its end stays there).
- **Folder view:** the `Files` section of the agents panel shows the focused project's tree (repo root, else the shell's
  folder). Click a folder to expand it (read only then), a file to view it; `target`, `node_modules`, `.git` and hidden
  entries are dimmed. Right-click a folder for `cd here` (into the focused shell), `Open in Explorer` or `Copy path`.
  Expanded folders are re-read when they change (one stat each every 2 s while visible); collapsed or hidden, it does no IO.
  `⬆` goes up one folder (anywhere on the disk); right-click a folder > `Show from here` makes it the top. The lock
  button keeps the view where it is: **Lock for this tab** (its splits all show that folder, other tabs follow their
  own) or **Lock everywhere** (every tab and split); **Follow the focused pane** unlocks.
- **Documents from the chat:** when Claude (or a subagent) writes or edits a `.md` / `.html` file, a `📄 N` chip
  appears on that Claude pane and on its card in the agents panel, highlighted while some were never opened.
  Click it to pick one: `open` shows it beside the pane, `⧉` pops it out into its own window. Up to 20 files per
  chat, most recent first; nothing opens on its own. Only files written with Claude's Write / Edit tools are seen
  (not ones a shell command creates).
- **Claude integration (automatic):** every pane gets a `claude` function that launches Claude Code with
  hooks and a short system prompt describing the terminal. Nothing is written to your Claude settings.
  - Agents panel: an animated pixel critter per session and per subagent (state: working / needs you / idle / done),
    with brief, current tool, elapsed time and tool-call count. The orchestrator sits on top and its subagents are
    laid out in a row beneath it. The lower half shows the project's git graph (branches, merges, tags, HEAD,
    uncommitted changes) when the project is a git repo.
  - Pick what the panel shows with the `⋯` button next to "Agents" (or right-click the panel): counts, system
    stats, agent cards, git, files, notes. Hidden parts take no room and do no work (no sampling, no git polling); the
    choice is remembered.
  - A live feed window opens for every subagent, side by side in a strip under the parent pane.
  - "Needs you" banner + tab highlight when a permission prompt is waiting (`Ctrl+Shift+J` jumps to it).
- **For Claude to use** (on PATH inside the terminal as `scut`):
  `scut open <file>`, `scut ctl run --name dev <cmd>` (side pane), `scut ctl split [h|v] [cmd]`, `scut ctl notify "msg"`, `scut ctl title "x"`.

## Shortcuts

Browser-style by default. Because programs in the pane use some of the same keys (Ctrl+T is Claude Code's task
list, Ctrl+W deletes a word in shells), **Ctrl+Shift+*key* gives the plain Ctrl+*key* to the program**:
Ctrl+Shift+T sends Ctrl+T, Ctrl+Shift+W sends Ctrl+W, Ctrl+Shift+1…9 send Ctrl+1…9.

| Keys | Action |
|---|---|
| Ctrl+T | New tab |
| Ctrl+Shift+N | New tab running Claude |
| Ctrl+W | Close pane or feed (the tab with its last pane) |
| Ctrl+1…8 / Ctrl+9 | Go to tab 1…8 / last tab |
| Ctrl+Tab / Ctrl+Shift+Tab | Next / previous tab |
| Ctrl+PgUp / PgDn | Previous / next tab |
| Ctrl+Shift+D / E | Split side by side / stacked |
| Ctrl+Shift+A | Split running Claude |
| Ctrl+Shift+Z | Zoom focused pane |
| Ctrl+Shift+B | Move the focused pane to a new tab |
| Ctrl+Shift+M | Move the focused pane (a lone pane: its tab) to a new window; in that window, back |
| Ctrl+Shift+Q (twice) | Quit and end all sessions |
| Ctrl+Shift+O | Toggle agents panel |
| Ctrl+Shift+F | Toggle automatic subagent feeds |
| Ctrl+Shift+J | Jump to the agent that needs you |
| Alt+Arrows | Move between panes |
| Ctrl+Shift+T / W / 1…9 | Send Ctrl+T / W / 1…9 to the program |
| `⋯` / right-click the panel | Show or hide its parts |
| Click a pane's name tag | Pane menu: close, swap, side by side ⇄ stacked, move to a new tab / window / another tab |
| Drag a name tag / `Ctrl+Alt`+drag a pane | Move it beside another pane, or onto its middle to swap |
| Right-click a tab | Rename, move to a new window |
| Select with mouse / right-click | Copy (automatic) / paste |
| Shift+drag / Shift+right-click | Select / paste in apps that use the mouse (Claude Code) |
| Ctrl+click | Open a link or file |
| Mouse wheel | Scroll back; in full-screen apps like Claude Code, scrolls the app |

### Changing the shortcuts

`?` (top right) > **Edit shortcuts** opens `%LOCALAPPDATA%\scuttle\keys.json`, created with every default the first
time. Save it and the change applies within a few seconds, no restart. Each entry is `"keys": "action"`; keys you
leave out keep their default, and deleting the file brings all defaults back. Problems (an unknown key or action,
broken JSON) show up as a notice in the agents panel and that entry is ignored.

```json
{
  "ctrl+t": "send",
  "ctrl+shift+t": "new_tab",
  "ctrl+w": null,
  "ctrl+shift+w": "close",
  "alt+1": "tab_1"
}
```

This gives Ctrl+T and Ctrl+W back to the programs (`"send"` or `null`: the key goes to the program in the pane; a
Ctrl+Shift key set to `send` arrives as the plain Ctrl key) and moves new tab / close to Ctrl+Shift+T / W (the old Scuttle keys).

- **Keys:** `ctrl`, `shift`, `alt` joined with `+` to a letter, a digit, `f1`…`f12`, `tab`, `pageup`, `pagedown`,
  `left`, `right`, `up`, `down`, `home`, `end`, `insert`, `delete`, `enter`, `space`, `backspace` or `esc`. A key
  needs Ctrl or Alt (F-keys work alone); Ctrl+C / Ctrl+V / Ctrl+X stay copy and paste.
- **Actions:** `new_tab`, `new_claude_tab`, `split_side_by_side`, `split_stacked`, `split_claude`, `close`,
  `next_tab`, `prev_tab`, `tab_1` … `tab_9`, `last_tab`, `next_pane`, `prev_pane`, `toggle_panel`, `toggle_feeds`,
  `jump_attention`, `zoom`, `pane_to_tab`, `pane_to_window`, `quit_all`, `send`.
- Entries whose name starts with `//` are comments.

## How the Claude integration works

`src/integration.rs` creates a per-run directory in `%TEMP%\scuttle\<pid>` with a hooks `settings.json`
(passed via `claude --settings`), a system-prompt file, and an `init.ps1` that defines the `claude` wrapper.
Hook payloads are forwarded by `scut hook` into `events/<pane>.jsonl`, tailed by the app and applied to
sessions in `src/events.rs` (pure logic, unit-tested). Because Claude Code has no hook for some transitions
(e.g. rejecting a permission prompt), hook state is reconciled against what is on screen
(`Session::reconcile`). Claude subcommands (`claude mcp`, `claude update`, ...) pass through untouched.

## Tests and dev tools

```powershell
cargo test                       # layout, event handling, state reconciliation
$env:SCUTTLE_DEV = 1             # enables test automation: scut ctl send|key|dump|shot|modes|mouse|chord|update|tab|...
tools\e2e.ps1                    # helpers to drive a running instance (off-screen, never steals focus)
```

In dev mode the window opens inactive and off-screen, and `scut ctl shot <file>` writes a PNG of the app's own frame.
To test updating, create `%LOCALAPPDATA%\scuttle\update-test` (or under `SCUTTLE_HOME`): the button shows at the
next start. Its first line may name a local `Scuttle-Setup.exe` to install; a line `restart` forces the
session-restart path. `SCUTTLE_INSTALL_DIR` makes the installer and updater use another folder.

## Branches and releases

Work happens on `sit` (system integration testing): build and test there, including installers from
`tools\release.ps1`. When it is good, merge into `master`, bump the version in `Cargo.toml` and
`installer\Cargo.toml`, and run `tools\release.ps1 -Publish`: it only runs on a clean, pushed `master`, tags
`vX.Y.Z` and publishes the GitHub release with `Scuttle-Setup.exe` and `update.json` (version + daemon protocol,
which tells running windows whether sessions can keep running). Bump `proto::VERSION` whenever the daemon
protocol changes.

## Not built yet

Saved/named layouts, command palette, config file / themes,
scrollback search, showing subagent reasoning text (only tool calls are shown).

## Build from source

You need Rust (the GNU toolchain) and a MinGW-w64 toolchain on `PATH` (`windres` is used to embed the icon).

```powershell
cargo build --release -j 2        # -> target\release\scuttle.exe and scut.exe
.\run.ps1                         # build and run
.\tools\release.ps1               # also builds the installer -> dist\Scuttle-Setup.exe (+ SHA-256, update.json)
```

Layout: `src/` is the app (`daemon.rs` owns the shells, `client.rs`/`app.rs` are the window, `integration.rs` is the
Claude glue, `events.rs` the agent state machine), `src/bin/scut.rs` is the helper CLI that Claude and the hooks call,
and `installer/` is the installer, a standalone crate that embeds the two exes.

## License

Scuttle is licensed under the MIT license with the Commons Clause condition. See [LICENSE](LICENSE) for the full
terms. In plain English:

- You may use, modify and share Scuttle for free, including at work.
- You may not sell Scuttle, or a product or service whose value comes mainly from it. Paid hosting or paid support
  of Scuttle count as selling.

Because of that restriction, Scuttle is source-available, not "open source" as the OSI defines it. If you need
different terms, contact the author on GitHub: [github.com/Lebowzz](https://github.com/Lebowzz).

Contributions are accepted under the same [LICENSE](LICENSE).

The released executables include third-party Rust crates and fonts under their own licenses; see
[THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md).
