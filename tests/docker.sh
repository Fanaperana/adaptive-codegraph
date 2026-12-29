#!/bin/sh
# Check a built image on a small project: sh tests/docker.sh <image>
set -eu
image="$1"
dir="$(mktemp -d)"
trap 'rm -rf "$dir"' EXIT
mkdir "$dir/src"
printf '[package]\nname = "demo"\n' > "$dir/Cargo.toml"
printf 'pub fn save() {}\npub fn run() { save() }\n' > "$dir/src/lib.rs"
# As the current user, without network: the model must be in the image.
run() { docker run --rm -i --network none --user "$(id -u):$(id -g)" -v "$dir:/work" "$image" "$@"; }

run callers save | tee /dev/stderr | grep -q "run - src/lib.rs:2"
run search "persist data" | tee /dev/stderr | grep -q save

printf '%s\n' \
    '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"test","version":"0"}}}' \
    '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"callers","arguments":{"symbol":"save"}}}' |
    run mcp | tee /dev/stderr | grep -q "run - src/lib.rs:2"

# Edits are seen by the next command, and the user owns the index.
printf 'pub fn again() { save() }\n' >> "$dir/src/lib.rs"
run callers save | tee /dev/stderr | grep -q again
test "$(stat -c %u "$dir/.adaptive-codegraph/graph.bin")" = "$(id -u)"
echo "image ok"
