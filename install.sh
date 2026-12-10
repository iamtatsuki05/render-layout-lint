#!/usr/bin/env bash
set -euo pipefail

REPO="iamtatsuki05/render-layout-lint"
VERSION="${RLL_VERSION:-v0.2.0}"
INSTALL_DIR="${RLL_INSTALL_DIR:-$HOME/.local/bin}"

OS="$(uname -s)"
ARCH="$(uname -m)"

case "${OS}-${ARCH}" in
  Linux-x86_64)          TARGET="x86_64-unknown-linux-gnu" ;;
  Linux-aarch64|Linux-arm64) TARGET="aarch64-unknown-linux-gnu" ;;
  Darwin-arm64|Darwin-aarch64) TARGET="aarch64-apple-darwin" ;;
  Darwin-x86_64)         TARGET="x86_64-apple-darwin" ;;
  *)
    echo "Unsupported platform: ${OS}-${ARCH}. Install from source with: cargo install --git https://github.com/${REPO}" >&2
    exit 1
    ;;
esac

URL="https://github.com/${REPO}/releases/download/${VERSION}/render-layout-lint-${TARGET}.tar.gz"
TMP_DIR="$(mktemp -d)"
trap 'rm -rf "$TMP_DIR"' EXIT

echo "Downloading render-layout-lint (${VERSION}, ${TARGET})..." >&2
curl -fsSL "$URL" -o "$TMP_DIR/rll.tar.gz"
if curl -fsSL "${URL}.sha256" -o "$TMP_DIR/rll.tar.gz.sha256" 2>/dev/null; then
  EXPECTED="$(awk '{print $1}' "$TMP_DIR/rll.tar.gz.sha256")"
  if command -v sha256sum >/dev/null 2>&1; then
    ACTUAL="$(sha256sum "$TMP_DIR/rll.tar.gz" | awk '{print $1}')"
  else
    ACTUAL="$(shasum -a 256 "$TMP_DIR/rll.tar.gz" | awk '{print $1}')"
  fi
  if [ "$EXPECTED" != "$ACTUAL" ]; then
    echo "SHA-256 checksum mismatch for ${URL}" >&2
    exit 1
  fi
fi

tar -xzf "$TMP_DIR/rll.tar.gz" -C "$TMP_DIR"
mkdir -p "$INSTALL_DIR"
install -m 0755 "$TMP_DIR/render-layout-lint" "$INSTALL_DIR/render-layout-lint"
echo "Installed render-layout-lint to ${INSTALL_DIR}/render-layout-lint" >&2
"$INSTALL_DIR/render-layout-lint" --version
