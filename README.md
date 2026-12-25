<p align="center"><img src="assets/icon.png" width="96" alt="Scuttle"></p>

# Scuttle

**A fast, tiny terminal for Windows and Linux, built for [Claude Code](https://claude.com/claude-code).**
Tabs and splits like tmux, sessions that survive closing the window, and a live, animated overview of your Claude
session and every subagent it spawns, with the project's git graph underneath.

<p align="center"><a href="https://github.com/Lebowzz/scuttle/releases/latest/download/Scuttle-Setup.exe"><img src="docs/download.svg" width="340" alt="Download Scuttle-Setup.exe for Windows"></a></p>
<p align="center"><sub>Windows 10 (1809) or newer · <a href="docs/linux.md">Linux</a> · <a href="#install">Install steps</a> · <a href="https://github.com/Lebowzz/scuttle/releases">All versions</a></sub></p>

<p align="center"><img src="docs/screenshot.png" alt="Scuttle: a shell pane, a Claude session with three subagents and their live feeds, and the git graph" width="900"></p>
<p align="center"><sub>Screenshots show the real app with a demo project and simulated Claude activity.</sub></p>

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
- **Light.** About 18 MB installed, and about 45 MB of RAM for a fresh window.

## What it does

- **Tabs and splits:** drag panes to rearrange them, or move them to their own window.
- **Agents panel:** see what each Claude session and subagent is doing, and jump to the one that needs you.
- **Git graph:** branches, merges and uncommitted changes of the project you are in.
- **Folder view:** browse the project and click a file to open it.
- **Document and code viewer:** read markdown and code beside your shell, including the documents Claude writes.
- **Mouse-friendly:** select to copy, right-click to paste, Ctrl+click to open links.
- **Side panes for Claude:** it can open files, run a dev server or notify you.

**[All features in detail](docs/features.md)**

**See which agent needs you**

<p align="center"><img src="docs/agents.png" alt="Agents panel: one subagent working, one waiting for permission, one done" width="600"></p>

**Read documents and code beside your shell**

<p align="center"><img src="docs/documents.png" alt="A shell, a rendered markdown document, a code file and the folder view" width="900"></p>

**Split a tab into as many panes as you need**

<p align="center"><img src="docs/splits.png" alt="One tab split into three shell panes" width="900"></p>

## Good to know

- **Closing the window ends nothing.** Your shells and Claude sessions keep running; open Scuttle again to pick up where
  you left off. To really quit, press `Ctrl+Shift+Q` twice.
- **Updates are one click.** An **↑ Update** button appears next to **Agents** when there is a new version. Your sessions
  normally keep running; if an update has to restart them, your layout and Claude chats come back.
- **It stays small.** About 18 MB installed. In Task Manager, a fresh window takes about 45 MB of RAM and a busy one about
  85 MB, plus 3 to 35 MB for the background process.

More on [sessions](docs/features.md#sessions), [updates](docs/features.md#updates) and
[resource use](docs/features.md#resource-use).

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
