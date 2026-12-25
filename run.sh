#!/usr/bin/env bash
set -euo pipefail
export PATH="$HOME/.cargo/bin:$PATH"
# Run optimized release build for full 120fps ProMotion Metal GPU rendering!
exec cargo run --release --bin tact "$@"
