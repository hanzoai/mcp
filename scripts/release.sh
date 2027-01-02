#!/usr/bin/env bash
# release.sh [TAG]: build hanzo-mcp for every target; its tests ran in CI for the same commit (hanzo.yml). With TAG, put the files on TAG's GitHub release, where
# hanzo.sh downloads them, and publish it: a release has every target or is not there.
# Run it through scripts/rust.sh, with zig and cargo-zigbuild on PATH, MACOS_SDK (a folder) and, for a TAG, TOKEN.
set -euo pipefail
tag=${1:-}
cd "$(dirname "$0")/../rust"

# The compiler brings the standard library of its own machine; the others are added to a copy of it.
root=$(mktemp -d)
out=$(mktemp -d)
trap 'rm -rf "$root" "$out"' EXIT
cp -rs "$(rustc --print sysroot)/." "$root/"
find "$root" -type d -exec chmod u+w {} +
fetch_std() {
  local target=$1 sum=$2 name="rust-std-1.100.1-$1" archive="$root/std-$1.tar.xz"
  curl -fsSL --proto '=https' --retry 12 --retry-delay 10 --retry-all-errors \
    "https://static.rust-lang.org/dist/2026-11-27/$name.tar.xz" -o "$archive"
  printf '%s  %s\n' "$sum" "$archive" | sha256sum -c -
}
std_targets=()
pids=()
while read -r target sum; do
  std_targets+=("$target")
  fetch_std "$target" "$sum" &
  pids+=("$!")
done <<'STD'
aarch64-unknown-linux-gnu 0d3133492cb063e54073458f05dc59d7ec05a944f6942f47854b6aef74b6ec26
x86_64-pc-windows-gnu 3a0f58898d137dd68c8cfc3533989914420d7f4135cde62fbefec2d9a83058d6
x86_64-apple-darwin c3e882195d02fc6af0444a67e2929431f041d867ca1018a853acb61052108c4c
aarch64-apple-darwin 8095a1b29a4ea8cc9233515a47aacc7708c2ff79a5b9b914242ce4dff1627b84
STD
for pid in "${pids[@]}"; do
  wait "$pid"
done
for target in "${std_targets[@]}"; do
  name="rust-std-1.100.1-$target"
  tar -xJf "$root/std-$target.tar.xz" -C "$root" --strip-components=2 "$name/rust-std-$target"
  rm -f "$root/std-$target.tar.xz"
done
export RUSTFLAGS="--sysroot=$root ${RUSTFLAGS:-}"

# Build, pack, and immediately drop target/$triple one target at a time:
# keeps peak disk under ~2.5 GiB, avoids concurrent heavy links, and respects
# per-architecture crate features (hanzo-rsi asks for sha2's ARM assembler).
# hanzo.sh asks for these names and `sha256sum -c` checksum files.
build_and_pack() {
  local triple=$1 name=$2 bin=$3
  case "$triple" in
    *-apple-darwin)
      SDKROOT="$MACOS_SDK" cargo zigbuild --release --locked --bin hanzo-mcp --target="$triple"
      ;;
    *)
      cargo zigbuild --release --locked --bin hanzo-mcp --target="$triple"
      ;;
  esac
  tar -C "target/$triple/release" -czf "$out/hanzo-mcp-$name.tar.gz" "$bin"
  (cd "$out" && sha256sum "hanzo-mcp-$name.tar.gz" > "hanzo-mcp-$name.tar.gz.sha256")
  rm -rf "target/$triple"
}
build_and_pack x86_64-unknown-linux-gnu linux-amd64 hanzo-mcp
build_and_pack x86_64-pc-windows-gnu windows-amd64 hanzo-mcp.exe
build_and_pack aarch64-unknown-linux-gnu linux-arm64 hanzo-mcp
build_and_pack x86_64-apple-darwin darwin-amd64 hanzo-mcp
build_and_pack aarch64-apple-darwin darwin-arm64 hanzo-mcp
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
