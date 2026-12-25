#!/bin/sh
# Installs Scuttle for the current user (no root): ./install.sh, or ./install.sh --uninstall
# Running windows and sessions are left alone: a window offers to restart into the new version.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
data=${XDG_DATA_HOME:-$HOME/.local/share}
lib=$HOME/.local/lib/scuttle
bin=$HOME/.local/bin
desktop=$data/applications/scuttle.desktop
icon=$data/icons/hicolor/256x256/apps/scuttle.png

if [ "${1:-}" = --uninstall ]; then
  rm -f "$bin/scuttle" "$desktop" "$icon"
  for f in scuttle scut version.json LICENSE THIRD-PARTY-NOTICES.md CRATES.txt; do rm -f "$lib/$f"; done
  rmdir "$lib" 2>/dev/null || true
  echo "Scuttle is uninstalled. Settings and notes are still in ${XDG_STATE_HOME:-$HOME/.local/state}/scuttle"
  exit 0
fi

mkdir -p "$lib" "$bin" "$(dirname "$desktop")" "$(dirname "$icon")"
# A running program can't be overwritten, but its name can be given to a new file. version.json goes last: windows
# take it as the sign that a new version is ready.
put() { cp "$here/$1" "$2.new" && mv -f "$2.new" "$2"; }
for f in scuttle scut LICENSE THIRD-PARTY-NOTICES.md CRATES.txt version.json; do put "$f" "$lib/$f"; done
chmod 755 "$lib/scuttle" "$lib/scut"
ln -sf "$lib/scuttle" "$bin/scuttle"
# The full path: the desktop's PATH may not have ~/.local/bin.
sed "s|^Exec=.*|Exec=\"$lib/scuttle\"|" "$here/scuttle.desktop" > "$desktop"
put icon.png "$icon"
command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database -q "$(dirname "$desktop")" 2>/dev/null || true

echo "Scuttle is installed. Start it from your applications menu, or with: scuttle"
case ":$PATH:" in *":$bin:"*) ;; *) echo "($bin is not on your PATH; until it is, use $bin/scuttle)" ;; esac
