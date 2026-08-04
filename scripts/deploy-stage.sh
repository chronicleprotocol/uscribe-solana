#!/usr/bin/env bash
#
# Completely refresh the STAGE (devnet) uScribe deployment after the rewrite:
# build + deploy all three programs to devnet under FRESH program IDs, then run
# uscribe-ops to wire the governance model, lift the mock-API
# validators, create the ETH/USD feed + route, and write the chronicles configs
# to ../chronicles/solana/stage/solana-devnet.
#
# Fresh IDs are the default (and the reason this "refreshes" cleanly): the old
# stage programs' upgrade authority is the old governance vault, and their PDAs
# are already initialised — reusing them cannot be re-initialised. New IDs give
# clean PDAs the deployer controls. This REWRITES declare_id!/Anchor.toml via
# `anchor keys sync` (a real source change — commit it), unless FRESH_IDS=0.
#
# Usage:
#   scripts/deploy-stage.sh
#
# The deployer key must be a KEYPAIR FILE — anchor / `solana program deploy` /
# `set-upgrade-authority` sign from a file only. If your deployer is a
# password-protected seed-phrase key, materialise it to a tmpfs file first (eg
# under /dev/shm) with your own key tooling and point DEPLOYER_KEYPAIR at it;
# shred it afterwards. This script only reads the file.
#
# Env:
#   RPC_URL           default https://api.devnet.solana.com
#   DEPLOYER_KEYPAIR  path to a keypair FILE (default ~/.config/solana/id.json)
#   FRESH_IDS         1 (default) generate new program keypairs; 0 reuse existing
#   MIN_SOL           required deployer balance, default 6
#   BAR / DEVS / THRESHOLD / TIME_LOCK / FEED_NAME / VALIDATORS_FILE
#                     forwarded to uscribe-ops (see docs/Deployment.md)
#
# Requires: solana (Agave) + anchor 0.31 + a Rust toolchain, and a funded devnet
# deployer. Devnet's faucet caps ~2 SOL/request — top up with several requests
# or https://faucet.solana.com before running.

set -euo pipefail

export PATH="/home/max/.local/share/solana/install/active_release/bin:$PATH"
cd "$(dirname "$0")/.."
REPO="$(pwd)"

RPC_URL="${RPC_URL:-https://api.devnet.solana.com}"
DEPLOYER_KEYPAIR="${DEPLOYER_KEYPAIR:-$HOME/.config/solana/id.json}"
FRESH_IDS="${FRESH_IDS:-1}"
MIN_SOL="${MIN_SOL:-6}"
PROGRAMS=(verifier uscribe_val_consumer uscribe_val_router)

echo ">> [0/5] preflight"
command -v solana >/dev/null || { echo "solana CLI not found"; exit 1; }
command -v anchor >/dev/null || { echo "anchor not found"; exit 1; }
[[ -f "$DEPLOYER_KEYPAIR" ]] || { echo "deployer keypair not found: $DEPLOYER_KEYPAIR (materialise your key to a file and set DEPLOYER_KEYPAIR)"; exit 1; }
DEPLOYER="$(solana-keygen pubkey "$DEPLOYER_KEYPAIR")"
BAL="$(solana balance "$DEPLOYER" --url "$RPC_URL" | awk '{print $1}')"
echo "   rpc:      $RPC_URL"
echo "   deployer: $DEPLOYER"
echo "   balance:  ${BAL} SOL (need >= ${MIN_SOL})"
awk -v b="$BAL" -v m="$MIN_SOL" 'BEGIN{ if (b+0 < m+0) exit 1 }' || {
  echo "   deployer balance too low; fund it (https://faucet.solana.com) and retry"
  exit 1
}
cargo build -p uscribe-ops --release

echo ">> [1/5] program ids"
if [[ "$FRESH_IDS" == "1" ]]; then
  mkdir -p target/deploy
  for NAME in "${PROGRAMS[@]}"; do
    echo "   new keypair: $NAME"
    solana-keygen new --force --no-bip39-passphrase -s -o "target/deploy/${NAME}-keypair.json" >/dev/null
  done
else
  echo "   reusing existing target/deploy/*-keypair.json"
fi
anchor keys sync                 # declare_id!/Anchor.toml <- target/deploy/*-keypair.json
for NAME in "${PROGRAMS[@]}"; do
  echo "   $NAME = $(solana-keygen pubkey "target/deploy/${NAME}-keypair.json")"
done

echo ">> [2/5] build (per-program to bound peak memory)"
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-2}"
mkdir -p target/idl
for NAME in "${PROGRAMS[@]}"; do
  echo "   idl: $NAME"
  nice -n 10 anchor idl build -p "$NAME" --skip-lint -o "target/idl/$NAME.json" >/dev/null
done
nice -n 10 "$REPO/build.sh"       # the deployable per-program .so

echo ">> [3/5] deploy to devnet (deployer = initial upgrade authority)"
for NAME in "${PROGRAMS[@]}"; do
  echo "   deploying $NAME"
  solana program deploy \
    "target/deploy/$NAME.so" \
    --program-id "target/deploy/$NAME-keypair.json" \
    --url "$RPC_URL" \
    --keypair "$DEPLOYER_KEYPAIR"
done

echo ">> [4/5] initialise + write chronicles configs"
RPC_URL="$RPC_URL" DEPLOYER_KEYPAIR="$DEPLOYER_KEYPAIR" \
  "$REPO/target/release/uscribe-ops" init-verifier --bar "${BAR:-1}"
  "$REPO/target/release/uscribe-ops" init-consumer --offboarder "$GOV_VAULT"
  "$REPO/target/release/uscribe-ops" init-router   --retargeter "$GOV_VAULT"

echo ">> [5/5] done."
echo "     chronicles configs written to ../chronicles/solana/stage/solana-devnet"
echo "     new program ids are in Anchor.toml + declare_id! — commit them"
