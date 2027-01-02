#!/usr/bin/env bash
# rust.sh COMMAND...: run a command with the Rust this project is released with, pinned by hanzoai/ci.
set -euo pipefail
pin=70160a6990b52342b3e3675d8b3f3286f386c204
sum=3efcd26cc5ad1d219c5348039ecf89df200790835d8854605b1fd198fd823d00
dir=$(mktemp -d)
git init -q "$dir"
git -C "$dir" fetch -q --depth 1 https://git.hanzo.ai/hanzoai/ci.git "$pin"
git -C "$dir" cat-file blob "$pin:bin/rust-toolchain" > "$dir/rust-toolchain"
echo "$sum  $dir/rust-toolchain" | sha256sum -c -
exec bash "$dir/rust-toolchain" 1.100.1 -- "$@"
