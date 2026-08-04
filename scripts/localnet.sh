#!/usr/bin/env bash
#
# End-to-end local harness: build + deploy all programs onto a fresh local
# validator (with Squads v4 cloned from mainnet), wire governance, and run the
# poke / read / upgrade tests (`uscribe-ops e2e`).
#
# Usage:  ./scripts/localnet.sh
# Requires: solana/Agave, anchor 0.31 (for the IDLs), a Rust toolchain, and
#           internet access once (to clone the Squads v4 program from mainnet).

set -euo pipefail

export PATH="/home/max/.local/share/solana/install/active_release/bin:$PATH"
cd "$(dirname "$0")/.."
REPO="$(pwd)"

RPC="http://127.0.0.1:8899"
LEDGER="$REPO/.test-ledger"
SQUADS_PROGRAM="SQDS4ep65T869zMMBKyuUq6aD6EgTu8psMjkvj52pCf"
MAINNET="https://api.mainnet-beta.solana.com"

VALIDATOR_PID=""
cleanup() {
  if [[ -n "$VALIDATOR_PID" ]] && kill -0 "$VALIDATOR_PID" 2>/dev/null; then
    echo ">> stopping validator ($VALIDATOR_PID)"
    kill "$VALIDATOR_PID" 2>/dev/null || true
    wait "$VALIDATOR_PID" 2>/dev/null || true
  fi
}
trap cleanup EXIT

echo ">> [1/6] syncing program ids to deploy keypairs + building"
# Cap cargo parallelism: a whole-workspace `anchor build` (lto="fat", codegen-units=1
# across 3 programs at once) exhausts RAM on modest machines. We instead build each
# program's IDL and .so separately, which keeps peak memory bounded.
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-2}"

anchor keys sync                 # declare_id!/Anchor.toml <- target/deploy/*-keypair.json

mkdir -p target/idl
for NAME in verifier uscribe_val_consumer uscribe_val_router; do
  echo "   idl: $NAME"
  nice -n 10 anchor idl build -p "$NAME" --skip-lint -o "target/idl/$NAME.json" >/dev/null
done

nice -n 10 "$REPO/build.sh"      # the deployable per-program .so

echo ">> [2/6] building the ops binary"
cargo build -p uscribe-ops --release
OPS="$REPO/target/release/uscribe-ops"
# Squads' program-config PDA is a protocol constant: ["multisig","program_config"].
PROGRAM_CONFIG="BSTq9w3kZwNwpBXJEvTZz2G9ZTNyKBvoSeXMvwb4cNZr"

echo ">> [3/6] starting local validator (cloning Squads v4 from mainnet)"
rm -rf "$LEDGER"
solana-test-validator \
  --reset \
  --ledger "$LEDGER" \
  --url "$MAINNET" \
  --clone-upgradeable-program "$SQUADS_PROGRAM" \
  --clone "$PROGRAM_CONFIG" \
  > "$REPO/.test-ledger.log" 2>&1 &
VALIDATOR_PID=$!

solana config set --url "$RPC" >/dev/null
echo -n "   waiting for RPC"
for _ in $(seq 1 60); do
  if solana cluster-version >/dev/null 2>&1; then echo " ok"; break; fi
  echo -n "."; sleep 1
done
solana cluster-version >/dev/null 2>&1 || { echo " FAILED — see .test-ledger.log"; tail -20 "$REPO/.test-ledger.log"; exit 1; }

echo ">> [4/6] funding deployer + deploying programs"
solana airdrop 5000 >/dev/null
for NAME in verifier uscribe_val_consumer uscribe_val_router; do
  echo "   deploying $NAME"
  solana program deploy \
    "target/deploy/$NAME.so" \
    --program-id "target/deploy/$NAME-keypair.json" \
    >/dev/null
done

echo ">> [5/6] running e2e (governance + poke + upgrade)"
"$OPS" e2e

echo ">> [6/6] done"
