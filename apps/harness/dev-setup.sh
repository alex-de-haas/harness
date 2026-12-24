#!/bin/sh
set -eu
# Core invokes setup in a login shell and mounts source read-only.
export PATH="/usr/local/cargo/bin:$PATH"
export CARGO_HOME=/workspace/target/cargo-home
export CARGO_PROFILE_DEV_DEBUG=0
export npm_config_cache=/workspace/target/npm-cache
npm --prefix apps/harness/web ci --no-fund --no-audit
npm --prefix apps/harness/web run build
cargo build --locked -p haas-harness
