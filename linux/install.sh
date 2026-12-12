#!/bin/sh
# One-time setup: build, check this Discord build is compatible, install menu entry + watcher.
set -e
cd "$(dirname "$0")"
cargo build --release
./target/release/phoenix-stereo verify
./target/release/phoenix-stereo install
