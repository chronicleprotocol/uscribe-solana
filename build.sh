#!/usr/bin/env bash
# Build each program in isolation: keeps peak memory bounded (lto = "fat" +
# codegen-units = 1 across several programs at once exhausts RAM on modest
# machines), and guards against Cargo feature unification ever stripping a
# program's entrypoint should a program-to-program dependency reappear.
# Artifacts land in `target/deploy/*.so`.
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

# ELF e_flags byte (offset 48): 03 = SBPF v3, 00 = v0.
sbpf_flags() { od -An -tx1 -j48 -N1 "$1" | tr -d ' '; }

declare -A SO=(
  [programs/verifier]=verifier
  [programs/consumers/val]=uscribe_val_consumer
  [programs/consumers/val/router]=uscribe_val_router
)

for p in programs/verifier programs/consumers/val programs/consumers/val/router; do
  echo ">> building $p (arch $ARCH)"
  ( cd "$p" && cargo build-sbf --arch "$ARCH" )
  so="target/deploy/${SO[$p]}.so"
  # A default-arch build (eg a stray `anchor build`) leaves v0 artifacts that a
  # cache-hit `--arch v3` build happily re-links into target/deploy. Detect the
  # wrong arch and force one clean rebuild.
  if [ "$(sbpf_flags "$so")" != "03" ]; then
    echo ">> $so is not SBPF v3 (stale default-arch artifact) — forcing rebuild"
    touch "$p/src/lib.rs"
    ( cd "$p" && cargo build-sbf --arch "$ARCH" )
    [ "$(sbpf_flags "$so")" = "03" ] || { echo "!! $so still not SBPF v3"; exit 1; }
  fi
done

echo ">> sizes"
ls -la target/deploy/*.so
