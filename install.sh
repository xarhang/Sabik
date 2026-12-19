#!/usr/bin/env sh
set -eu

# Sabik (`sabik`) installer for Linux & macOS.
# Usage:
#   curl -fsSL https://raw.githubusercontent.com/xarhang/sabik/main/install.sh | sh
#   ./install.sh --from-source
# Environment variables:
#   SABIK_INSTALL_DIR  Destination directory (default: $HOME/.local/bin)
#   SABIK_VERSION      Release tag to download (default: latest)

REPO="xarhang/sabik"
PREFIX="${SABIK_INSTALL_DIR:-$HOME/.local/bin}"
FROM_SOURCE=0

for arg in "$@"; do
    case "$arg" in
        --from-source) FROM_SOURCE=1 ;;
        -h|--help)
            echo "Usage: install.sh [--from-source]"
            exit 0
            ;;
    esac
done

mkdir -p "$PREFIX"

if [ "$FROM_SOURCE" = "1" ] || { [ -f "./Cargo.toml" ] && command -v cargo >/dev/null 2>&1; }; then
    echo "Building Sabik release binary from source..."
    cargo build --release --no-default-features
    cp ./target/release/sabik "$PREFIX/sabik"
    chmod +x "$PREFIX/sabik"
    echo "Installed: $PREFIX/sabik"
    echo "Ensure $PREFIX is in your PATH, then run: sabik --help"
    exit 0
fi

OS="$(uname -s)"
ARCH="$(uname -m)"

case "$OS" in
    Linux)  OS_SLUG="linux" ;;
    Darwin) OS_SLUG="macos" ;;
    *)
        echo "Unsupported OS: $OS" >&2
        exit 1
        ;;
esac

case "$ARCH" in
    x86_64|amd64)  ARCH_SLUG="x86_64" ;;
    arm64|aarch64) ARCH_SLUG="aarch64" ;;
    *)
        echo "Unsupported architecture: $ARCH" >&2
        exit 1
        ;;
esac

ASSET="sabik-${OS_SLUG}-${ARCH_SLUG}.tar.gz"
if [ -n "${SABIK_VERSION:-}" ]; then
    BASE_URL="https://github.com/${REPO}/releases/download/${SABIK_VERSION}"
else
    BASE_URL="https://github.com/${REPO}/releases/latest/download"
fi

TMP_DIR="$(mktemp -d)"
trap 'rm -rf "$TMP_DIR"' EXIT INT TERM

echo "Downloading ${ASSET}..."
curl -fsSL "${BASE_URL}/${ASSET}" -o "${TMP_DIR}/${ASSET}"
curl -fsSL "${BASE_URL}/${ASSET}.sha256" -o "${TMP_DIR}/${ASSET}.sha256"

echo "Verifying SHA-256 checksum..."
(
    cd "$TMP_DIR"
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum -c "${ASSET}.sha256"
    elif command -v shasum >/dev/null 2>&1; then
        shasum -a 256 -c "${ASSET}.sha256"
    else
        echo "Warning: neither sha256sum nor shasum found; skipping checksum verification." >&2
    fi
)

tar -xzf "${TMP_DIR}/${ASSET}" -C "$TMP_DIR"
mv "${TMP_DIR}/sabik" "${PREFIX}/sabik"
chmod +x "${PREFIX}/sabik"

echo "Installed: ${PREFIX}/sabik"
case ":${PATH}:" in
    *":${PREFIX}:"*) ;;
    *) echo "Add ${PREFIX} to your PATH: export PATH=\"${PREFIX}:\$PATH\"" ;;
esac
echo "Run: sabik --help"
