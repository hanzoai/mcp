#!/usr/bin/env bash
# release.sh [TAG]: build hanzo-mcp for every target. With TAG, put the files on TAG's GitHub release, where
# hanzo.sh downloads them, and publish it: a release has every target or is not there.
# Run it through scripts/rust.sh, with zig and cargo-zigbuild on PATH, MACOS_SDK (a folder) and, for a TAG, TOKEN.
set -euo pipefail
tag=${1:-}
cd "$(dirname "$0")/../rust"

# What agents depend on comes first: it takes minutes and stops a bad release before the long part.
env -u HTTP_PROXY -u HTTPS_PROXY -u http_proxy -u https_proxy NO_PROXY=127.0.0.1,localhost CARGO_PROFILE_DEV_DEBUG=0 \
  cargo test --locked --test test_msg --test test_parity --test test_tool_surface

# The compiler brings the standard library of its own machine; the others are added to a copy of it.
root=$(mktemp -d)
cp -rs "$(rustc --print sysroot)/." "$root/"
find "$root" -type d -exec chmod u+w {} +
while read -r target sum; do
  name="rust-std-1.100.1-$target"
  curl -fsSL --proto '=https' --retry 12 --retry-delay 10 --retry-all-errors \
    "https://static.rust-lang.org/dist/2026-11-27/$name.tar.xz" -o "$root/std.tar.xz"
  echo "$sum  $root/std.tar.xz" | sha256sum -c -
  tar -xJf "$root/std.tar.xz" -C "$root" --strip-components=2 "$name/rust-std-$target"
done <<'STD'
aarch64-unknown-linux-gnu 0d3133492cb063e54073458f05dc59d7ec05a944f6942f47854b6aef74b6ec26
x86_64-pc-windows-gnu 3a0f58898d137dd68c8cfc3533989914420d7f4135cde62fbefec2d9a83058d6
x86_64-apple-darwin c3e882195d02fc6af0444a67e2929431f041d867ca1018a853acb61052108c4c
aarch64-apple-darwin 8095a1b29a4ea8cc9233515a47aacc7708c2ff79a5b9b914242ce4dff1627b84
STD
rm "$root/std.tar.xz"
export RUSTFLAGS="--sysroot=$root ${RUSTFLAGS:-}"

build() { cargo zigbuild --release --locked --bin hanzo-mcp "${@/#/--target=}"; }
build x86_64-unknown-linux-gnu aarch64-unknown-linux-gnu x86_64-pc-windows-gnu
SDKROOT="$MACOS_SDK" build x86_64-apple-darwin aarch64-apple-darwin

# hanzo.sh asks for these names, and for a checksum in the form `sha256sum -c` reads.
out=$(mktemp -d)
pack() {
  tar -C "target/$1/release" -czf "$out/hanzo-mcp-$2.tar.gz" "$3"
  (cd "$out" && sha256sum "hanzo-mcp-$2.tar.gz" > "hanzo-mcp-$2.tar.gz.sha256")
}
pack x86_64-unknown-linux-gnu linux-amd64 hanzo-mcp
pack aarch64-unknown-linux-gnu linux-arm64 hanzo-mcp
pack x86_64-apple-darwin darwin-amd64 hanzo-mcp
pack aarch64-apple-darwin darwin-arm64 hanzo-mcp
pack x86_64-pc-windows-gnu windows-amd64 hanzo-mcp.exe
ls -l "$out"
[ -n "$tag" ] || exit 0

api=https://api.github.com/repos/hanzoai/mcp
github() { printf 'header = "Authorization: Bearer %s"\n' "$TOKEN" | curl -fsS --retry 3 -K - -H 'Accept: application/vnd.github+json' "$@"; }
# A draft does not answer by its tag, so it is looked up in the list.
id=$(github "$api/releases?per_page=100" | jq -r --arg t "$tag" 'first(.[] | select(.tag_name == $t) | .id) // empty')
[ -n "$id" ] || id=$(github -X POST "$api/releases" \
  -d "$(jq -nc --arg t "$tag" '{tag_name: $t, name: ("hanzo-mcp " + $t), draft: true, generate_release_notes: true}')" | jq -r .id)
for file in "$out"/*; do
  name=$(basename "$file")
  # GitHub refuses a name twice, so a second run replaces its own file.
  old=$(github "$api/releases/$id/assets?per_page=100" | jq -r --arg n "$name" '.[] | select(.name == $n) | .id')
  [ -z "$old" ] || github -X DELETE "$api/releases/assets/$old"
  github -X POST -H 'Content-Type: application/octet-stream' --data-binary @"$file" \
    "https://uploads.github.com/repos/hanzoai/mcp/releases/$id/assets?name=$name" | jq -r '"uploaded \(.name)"'
done
github -X PATCH "$api/releases/$id" -d '{"draft": false}' | jq -r '"published \(.html_url)"'
