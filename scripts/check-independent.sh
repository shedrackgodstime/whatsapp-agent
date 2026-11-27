#!/usr/bin/env bash
# Verify every crate compiles and tests on its own, with no feature help from siblings.
set -euo pipefail

for crate in wa-domain wa-contracts wa-agent wa-config wa-state wa-llm wa-whatsapp wa-scheduler wa-web wa-mcp wa-app; do
  echo "== $crate: check (no default features)"
  cargo check -p "$crate" --no-default-features --all-targets
  echo "== $crate: test"
  cargo test -p "$crate" --all-features
done

echo "== domain purity"
if cargo tree -p wa-domain --all-features | grep -Eq 'axum|tokio|rusqlite|figment|notify|rig|whatsrust'; then
  echo "wa-domain acquired a framework/driver dependency" >&2
  exit 1
fi

echo "ALL CRATES INDEPENDENT"
