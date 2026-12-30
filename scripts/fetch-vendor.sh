#!/usr/bin/env bash
set -euo pipefail

# Pinned binary fetch + SHA-256 verification helper (no upstream git remote).
# Example: Chrome for Testing (Linux64) or CEF minimal Linux64 release tarball.
VENDOR_DIR="$(cd "$(dirname "$0")/.." && pwd)/vendor"
mkdir -p "$VENDOR_DIR"

ENGINE="${1:-chromium}"
URL="${2:-}"
EXPECTED_SHA256="${3:-}"

if [ -z "$URL" ] || [ -z "$EXPECTED_SHA256" ]; then
  cat <<'EOF'
Usage:
  ./scripts/fetch-vendor.sh <chromium|cef> <pinned_tar_or_zip_url> <expected_sha256>

Example (Chromium / Chrome-for-Testing Linux64):
  ./scripts/fetch-vendor.sh chromium \
    https://storage.googleapis.com/chrome-for-testing-public/131.0.6778.204/linux64/chrome-linux64.zip \
    <sha256_hex>

Example (CEF minimal Linux64):
  ./scripts/fetch-vendor.sh cef \
    https://cef-builds.spotifycdn.com/cef_binary_131.3.1%2Bg8c525a1%2Bchromium-131.0.6778.204_linux64_minimal.tar.bz2 \
    <sha256_hex>
EOF
  exit 1
fi

ARCHIVE="$VENDOR_DIR/${ENGINE}-pinned.archive"
if [ -f "$ARCHIVE" ] && printf '%s  %s\n' "$EXPECTED_SHA256" "$ARCHIVE" | sha256sum -c - >/dev/null 2>&1; then
  echo "Using cached verified archive $ARCHIVE"
else
  curl -fsSL -o "$ARCHIVE" "$URL"
  printf '%s  %s\n' "$EXPECTED_SHA256" "$ARCHIVE" | sha256sum -c -
fi
echo "SHA-256 verified for $ARCHIVE"

mkdir -p "$VENDOR_DIR/$ENGINE"
case "$URL" in
  *.zip) unzip -q -o "$ARCHIVE" -d "$VENDOR_DIR/$ENGINE" ;;
  *.tar.bz2) tar -xjf "$ARCHIVE" -C "$VENDOR_DIR/$ENGINE" --strip-components=1 ;;
  *.tar.gz|*.tgz) tar -xzf "$ARCHIVE" -C "$VENDOR_DIR/$ENGINE" --strip-components=1 ;;
  *) echo "Unsupported archive format: $URL" >&2; exit 1 ;;
esac
echo "Extracted into $VENDOR_DIR/$ENGINE"
