#!/usr/bin/env sh
# Linux: downloads the pinned llama.cpp server build into src-tauri/binaries (git-ignored).
#   scripts/fetch-llama-server.sh [vulkan|cpu]
set -eu
TAG=b12811
FLAVOR=${1:-vulkan}
case "$FLAVOR" in
  vulkan) NAME="llama-$TAG-bin-ubuntu-vulkan-x64.tar.gz" ;;
  cpu)    NAME="llama-$TAG-bin-ubuntu-x64.tar.gz" ;;
  *) echo "unknown flavor $FLAVOR" >&2; exit 1 ;;
esac
ROOT=$(cd "$(dirname "$0")/.." && pwd)
DEST="$ROOT/src-tauri/binaries"
TMP=$(mktemp -d)
URL="https://github.com/ggml-org/llama.cpp/releases/download/$TAG/$NAME"
echo "Downloading $URL"
curl -fL "$URL" -o "$TMP/$NAME"
# Check the digest GitHub publishes for the asset.
WANT=$(curl -fsL "https://api.github.com/repos/ggml-org/llama.cpp/releases/tags/$TAG" \
  | grep -A30 "\"name\": \"$NAME\"" | grep -m1 '"digest"' | sed 's/.*sha256:\([0-9a-f]*\).*/\1/')
GOT=$(sha256sum "$TMP/$NAME" | cut -d' ' -f1)
[ -n "$WANT" ] && [ "$WANT" = "$GOT" ] || { echo "SHA-256 mismatch ($GOT vs $WANT)" >&2; exit 1; }
mkdir -p "$DEST" && tar -xzf "$TMP/$NAME" -C "$TMP"
cp -r "$(dirname "$(find "$TMP" -name llama-server -type f | head -1)")"/* "$DEST"/
rm -rf "$TMP"
echo "llama-server ($FLAVOR, $TAG) installed in $DEST"
