#!/bin/sh
# One-time setup: build, check this Discord build is compatible, wrap its launcher, install menu entry + watcher.
set -e
cd "$(dirname "$0")/.."
cargo build --release -p phoenix-stereo-linux-cli -p phoenix-stereo-linux-hook
./target/release/phoenix-stereo verify
./target/release/phoenix-stereo install
