# Scuttle on Linux

Works on X11 and Wayland, with bash, zsh and fish. Any other shell runs too; plain `sh`-like ones get the `claude`
integration but don't report folder changes.

## Install

You need glibc 2.35 or newer (Ubuntu 22.04, Debian 12, Fedora 36). Download
[scuttle-linux-x86_64.tar.gz](https://github.com/Lebowzz/scuttle/releases/latest/download/scuttle-linux-x86_64.tar.gz).

Unpack `scuttle-linux-x86_64.tar.gz` and run `./install.sh`. It installs for your user only, without root:

| What | Where |
| --- | --- |
| Programs | `~/.local/lib/scuttle`, with a link in `~/.local/bin` |
| Menu entry and icon | `~/.local/share/applications`, `~/.local/share/icons` |
| Settings, notes, session state | `~/.local/state/scuttle` (closed to other users) |

`./install.sh --uninstall` removes the programs and keeps the settings. To update, run the new version's `install.sh`:
open windows then offer to restart into it, and sessions keep running.

## Build

Needs Rust and a C compiler (`build-essential` on Debian and Ubuntu).

```sh
cargo run --release           # try it
sh tools/linux/package.sh     # dist/scuttle-linux-x86_64.tar.gz
```

## Differences from Windows

- New versions are announced with a button that opens the download page; they are not installed from the window.
- Your shell's start-up files are read as usual, then Scuttle adds a `claude` function that passes its settings. An
  alias named `claude` keeps working through it.
- On Wayland a pane can't be dragged from one window to another, because Wayland doesn't tell programs where their
  windows are. Use `Ctrl+Shift+M` or the pane's menu. Window positions aren't remembered there either.
