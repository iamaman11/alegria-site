#!/usr/bin/env bash
# Compile every checked-in schema, including contracts not consumed by a build.
set -euo pipefail
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"
command -v protoc >/dev/null || { echo 'protoc is required' >&2; exit 1; }
command -v flatc >/dev/null || { echo 'flatc is required' >&2; exit 1; }
tmp_dir="$(mktemp -d)"
trap 'rm -rf "$tmp_dir"' EXIT
shopt -s nullglob
for dir in app/contracts/proto app/analytics_lab/proto; do
  files=("$dir"/*.proto)
  ((${#files[@]})) || { echo "No protobuf schemas in $dir" >&2; exit 1; }
  protoc -I "$dir" --descriptor_set_out="$tmp_dir/$(basename "$(dirname "$dir")").pb" --include_imports "${files[@]}"
done
schemas=(app/contracts/fbs/*.fbs)
((${#schemas[@]})) || { echo 'No FlatBuffers schemas found' >&2; exit 1; }
flatc --rust -o "$tmp_dir" "${schemas[@]}"
echo 'Schema compilation: OK'
