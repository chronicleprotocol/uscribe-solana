#!/usr/bin/env bash
# Build each program in isolation.
#
# A whole-workspace `anchor build` is broken here: `val-consumer` and `kisser`
# depend on `verifier` with `features = ["cpi"]` (which enables `no-entrypoint`),
# and Cargo feature unification then strips the verifier's OWN entrypoint in a
# workspace build — producing a ~900-byte, non-deployable `verifier.so`.
#
# Building each program from its own directory keeps only that program's dep
# graph in scope, so every program keeps its entrypoint. Artifacts land in
# `target/deploy/*.so`.
set -euo pipefail
cd "$(dirname "$0")"

# SBPF version to emit. `cargo build-sbf` still defaults to v0, but a current
# Agave validator (and solana-test-validator, which activates every feature gate
# in genesis) has v0 deployment disabled — deploying one fails with "Detected
# sbpf_version required by the executable which are not enabled". Build v3.
ARCH="${SBF_ARCH:-v3}"

# Cap parallelism: `lto = "fat"` + `codegen-units = 1` is memory-hungry, and
# building three programs' dep graphs at once can exhaust RAM on modest machines.
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-2}"

for p in programs/verifier programs/consumers/val programs/operators/kisser programs/consumers/val/router; do
  echo ">> building $p (arch $ARCH)"
  ( cd "$p" && cargo build-sbf --arch "$ARCH" )
done

echo ">> sizes"
ls -la target/deploy/*.so
