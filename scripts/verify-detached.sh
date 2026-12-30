#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT_DIR"

REMOTES="$(git remote -v)"
if [ -n "$REMOTES" ]; then
  echo "FAIL: git remote -v is not empty:" >&2
  echo "$REMOTES" >&2
  exit 1
fi

if grep -qE '^\[remote ' .git/config 2>/dev/null; then
  echo "FAIL: [remote found in .git/config" >&2
  exit 1
fi

if [ -d .github/workflows ]; then
  echo "FAIL: .github/workflows exists" >&2
  exit 1
fi

if grep -qE '0\.0\.0\.0' config/harness.toml 2>/dev/null | grep -vq '^#'; then
  :
fi

echo "VERIFIED_DETACHED_LOCAL_REPO: git remote -v is empty, zero push workflows."
