#!/bin/sh
set -eu

repo="noname-tools/noname"
dir="${NONAME_INSTALL_DIR:-$HOME/.local/bin}"

case "$(uname -s)" in
  Linux) os="unknown-linux-musl" ;;
  Darwin) os="apple-darwin" ;;
  *) echo "unsupported system: $(uname -s)" >&2; exit 1 ;;
esac

case "$(uname -m)" in
  x86_64 | amd64) arch="x86_64" ;;
  aarch64 | arm64) arch="aarch64" ;;
  *) echo "unsupported architecture: $(uname -m)" >&2; exit 1 ;;
esac

target="$arch-$os"
base="https://github.com/$repo/releases/latest/download"
file="noname-$target.tar.gz"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

echo "downloading noname for $target"
curl -fsSL "$base/$file" -o "$tmp/noname.tar.gz"
curl -fsSL "$base/SHA256SUMS" -o "$tmp/SHA256SUMS"

want="$(awk -v f="$file" '$2 == f || $2 == "*" f { print $1; exit }' "$tmp/SHA256SUMS")"
if [ -z "$want" ]; then
  echo "no checksum for $file in SHA256SUMS, not installing" >&2
  exit 1
fi
if command -v sha256sum >/dev/null 2>&1; then
  got="$(sha256sum "$tmp/noname.tar.gz" | cut -d' ' -f1)"
elif command -v shasum >/dev/null 2>&1; then
  got="$(shasum -a 256 "$tmp/noname.tar.gz" | cut -d' ' -f1)"
else
  echo "needs sha256sum or shasum to check the download" >&2
  exit 1
fi
if [ "$got" != "$want" ]; then
  echo "checksum mismatch for $file (wanted $want, got $got), not installing" >&2
  exit 1
fi

tar -xzf "$tmp/noname.tar.gz" -C "$tmp"
mkdir -p "$dir"
# copy next to the old binary and rename, so a failed write (full disk, ctrl+c) leaves the old one working
new="$dir/.noname.new.$$"
trap 'rm -rf "$tmp"; rm -f "$new"' EXIT
install -m 755 "$tmp/noname" "$new"
mv -f "$new" "$dir/noname"
echo "installed to $dir/noname"

case ":$PATH:" in
  *":$dir:"*) ;;
  *) echo "add $dir to your PATH to run noname" ;;
esac

command -v claude >/dev/null 2>&1 || echo "noname needs Claude Code: https://claude.com/claude-code"
