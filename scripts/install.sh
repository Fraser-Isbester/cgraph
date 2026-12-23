#!/bin/sh
# Install a released cgraph binary, checked against the release's checksums.
#   CGRAPH_VERSION  version to install (default: the latest release)
#   CGRAPH_BIN      directory to install into (default: ~/.local/bin)
set -eu

repo=https://github.com/Fraser-Isbester/cgraph
bin=${CGRAPH_BIN:-$HOME/.local/bin}

fail() { echo "cgraph: $1" >&2; exit 1; }

case "$(uname -s)/$(uname -m)" in
  Linux/x86_64) target=x86_64-unknown-linux-musl ;;
  Linux/aarch64 | Linux/arm64) target=aarch64-unknown-linux-musl ;;
  Darwin/arm64) target=aarch64-apple-darwin ;;
  Darwin/x86_64) target=x86_64-apple-darwin ;;
  *) fail "no prebuilt binary for $(uname -s) on $(uname -m); try: cargo install --git $repo cgraph" ;;
esac

version=${CGRAPH_VERSION:-}
if [ -z "$version" ]; then
  # GitHub answers /latest with a redirect to the tag, so no API and no token are needed.
  version=$(curl -fsSLo /dev/null -w '%{url_effective}' "$repo/releases/latest") || fail "no release found"
  version=${version##*/v}
fi
base=${CGRAPH_BASE_URL:-$repo/releases/download/v$version}
name=cgraph-$version-$target

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
curl -fsSL "$base/$name.tar.gz" -o "$work/$name.tar.gz" || fail "could not download $name"
curl -fsSL "$base/SHA256SUMS" -o "$work/SHA256SUMS" || fail "could not download checksums"

want=$(awk -v f="$name.tar.gz" '$2 == f { print $1 }' "$work/SHA256SUMS")
if command -v sha256sum >/dev/null; then got=$(sha256sum "$work/$name.tar.gz"); else got=$(shasum -a 256 "$work/$name.tar.gz"); fi
[ -n "$want" ] && [ "$want" = "${got%% *}" ] || fail "checksum mismatch for $name.tar.gz"

tar -xzf "$work/$name.tar.gz" -C "$work"
mkdir -p "$bin"
# Move into place, so that a running copy is replaced and never half-written.
cp "$work/$name/cgraph" "$bin/.cgraph.new"
mv -f "$bin/.cgraph.new" "$bin/cgraph"
echo "installed cgraph $version to $bin/cgraph"
case ":$PATH:" in *":$bin:"*) ;; *) echo "note: $bin is not on your PATH" ;; esac
