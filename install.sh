#!/usr/bin/env sh
set -eu

# PyStrict (`pys`) installer: builds from source if run inside repo or installs into ~/.local/bin/pys
PREFIX="${PYS_INSTALL_DIR:-$HOME/.local/bin}"
mkdir -p "$PREFIX"

if [ -f "./Cargo.toml" ] && command -v cargo >/dev/null 2>&1; then
    echo "Building PyStrict (pys) release binary..."
    cargo build --release
    cp ./target/release/pys "$PREFIX/pys"
    chmod +x "$PREFIX/pys"
    echo "Installed: $PREFIX/pys"
    echo "Ensure $PREFIX is in your PATH, then run: pys --help"
    exit 0
fi

echo "Run this script from the cloned pystrict repository with Rust/Cargo installed, or download a prebuilt archive from GitHub Releases."
exit 1
