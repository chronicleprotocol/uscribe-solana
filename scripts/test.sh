#!/usr/bin/env bash
#
# Program test suite (Rust, LiteSVM — no validator, runs in seconds).
#
# LiteSVM 0.6 doesn't load the SBPF v3 ELFs that build.sh produces for
# validator deploys, so the suite gets its own v0 artifacts in
# target/litesvm-deploy. The two artifact sets coexist: target/deploy stays
# v3 for real deploys, target/litesvm-deploy is tests-only.
#
# Usage:  ./scripts/test.sh              # build test artifacts + run
#         SKIP_BUILD=1 ./scripts/test.sh # reuse target/litesvm-deploy
#
# Requires: solana 4.x/Agave (cargo build-sbf), rust.

set -euo pipefail

export PATH="/home/max/.local/share/solana/install/active_release/bin:$PATH"
cd "$(dirname "$0")/.."
REPO="$(pwd)"

# Cap parallelism: `lto = "fat"` + `codegen-units = 1` is memory-hungry.
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-2}"

if [[ -z "${SKIP_BUILD:-}" ]]; then
  echo ">> [1/2] building SBPF v0 test artifacts (target/litesvm-deploy)"
  for p in programs/verifier programs/consumers/val programs/consumers/val/router; do
    ( cd "$p" && nice -n 10 cargo build-sbf --arch v0 --sbf-out-dir "$REPO/target/litesvm-deploy" )
  done
else
  echo ">> [1/2] SKIP_BUILD set — reusing target/litesvm-deploy"
fi

echo ">> [2/2] running the test suite"
cargo test --workspace
