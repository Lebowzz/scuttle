#!/bin/sh
# Builds dist/scuttle-linux-x86_64.tar.gz and its .sha256. Build on the oldest distribution to support: the program
# needs at least the glibc it was built with.
set -eu
cd "$(dirname "$0")/../.."
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
proto=$(sed -n 's/^pub const VERSION: u32 = \([0-9]*\);.*/\1/p' src/proto.rs)
name=scuttle-linux-$(uname -m)
cargo build --release --locked
out=dist/$name
rm -rf "$out"
mkdir -p "$out"
target=${CARGO_TARGET_DIR:-target}/release
cp "$target/scuttle" "$target/scut" LICENSE THIRD-PARTY-NOTICES.md tools/linux/install.sh tools/linux/scuttle.desktop "$out/"
cp assets/icon.png "$out/icon.png"
printf '{"version":"%s","proto":%s}\n' "$version" "$proto" > "$out/version.json"
cargo tree --locked -e normal --prefix none --format '{p} {l}' | grep -v '(proc-macro)' | sed 's/ (\/[^)]*)//; s/ (\*)$//' | sort -u > "$out/CRATES.txt"
chmod 755 "$out/scuttle" "$out/scut" "$out/install.sh"
tar -C dist --owner=0 --group=0 -czf "dist/$name.tar.gz" "$name"
(cd dist && sha256sum "$name.tar.gz" > "$name.tar.gz.sha256")
rm -rf "$out"
echo "v$version (protocol $proto): dist/$name.tar.gz"
cat "dist/$name.tar.gz.sha256"
