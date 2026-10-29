#!/bin/sh
# Daemon and CLI first: the Tauri bundler copies them into the package.
set -eu
cd "$(dirname "$0")/.."
cargo build --release
cd app
bun install --frozen-lockfile
bunx tauri build -b deb
