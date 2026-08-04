#!/usr/bin/env bash
#
# Stand up a full local deployment, following docs/Deployment.md:
#
#   build .so → start validator (Squads cloned from mainnet) → deploy the three
#   programs → create GOV + DEV multisigs → initialize verifier/consumer/router
#   → hand the owner roles and upgrade authorities over → fund the gov vault.
#
# Feeds, routes and chronicles configs are NOT created here: those are
# governance actions, done through Squads (see docs/Deployment.md).
#
# The validator is left RUNNING in the foreground (ctrl-c to stop). Run
# chro-sol from another terminal:
#     chro-sol cc local --chronicles ../chronicles
#
# Usage:  ./scripts/localnet-init.sh              # full run
#         SKIP_BUILD=1 ./scripts/localnet-init.sh # reuse existing target/deploy/*.so
#
# Requires: solana 4.x/Agave, anchor 0.31, a Rust toolchain, and internet (once) to
# clone Squads v4 from mainnet-beta.

set -euo pipefail

export PATH="/home/max/.local/share/solana/install/active_release/bin:$PATH"
cd "$(dirname "$0")/.."
REPO="$(pwd)"

RPC="http://127.0.0.1:8899"
LEDGER="$REPO/.test-ledger"
SQUADS_PROGRAM="SQDS4ep65T869zMMBKyuUq6aD6EgTu8psMjkvj52pCf"
MAINNET="https://api.mainnet-beta.solana.com"
CHRONICLES="${CHRONICLES:-$REPO/../chronicles}"

VALIDATOR_PID=""
cleanup() {
  if [[ -n "$VALIDATOR_PID" ]] && kill -0 "$VALIDATOR_PID" 2>/dev/null; then
    echo ">> stopping validator ($VALIDATOR_PID)"
    kill "$VALIDATOR_PID" 2>/dev/null || true
  fi
}
trap cleanup EXIT

echo ">> [0/5] node deps"

if [[ -z "${SKIP_BUILD:-}" ]]; then
  echo ">> [1/5] building program .so (SBPF v3)"
  anchor keys sync >/dev/null
  mkdir -p target/idl
  for NAME in verifier uscribe_val_consumer uscribe_val_router; do
    nice -n 10 anchor idl build -p "$NAME" --skip-lint -o "target/idl/$NAME.json" >/dev/null
  done
  nice -n 10 "$REPO/build.sh" >/dev/null
else
  echo ">> [1/5] SKIP_BUILD set — reusing target/deploy/*.so"
fi

echo ">> [2/5] starting validator (cloning Squads v4 from mainnet)"
# Squads' program-config PDA is a protocol constant: ["multisig","program_config"].
PROGRAM_CONFIG="BSTq9w3kZwNwpBXJEvTZz2G9ZTNyKBvoSeXMvwb4cNZr"
rm -rf "$LEDGER"
solana-test-validator --reset --ledger "$LEDGER" \
  --url "$MAINNET" \
  --clone-upgradeable-program "$SQUADS_PROGRAM" \
  --clone "$PROGRAM_CONFIG" \
  > "$REPO/.test-ledger.log" 2>&1 &
VALIDATOR_PID=$!

solana config set --url "$RPC" >/dev/null
echo -n "   waiting for RPC"
for _ in $(seq 1 90); do
  if solana cluster-version >/dev/null 2>&1; then echo " ok"; break; fi
  echo -n "."; sleep 1
done
solana cluster-version >/dev/null 2>&1 || { echo " FAILED — see .test-ledger.log"; tail -20 "$REPO/.test-ledger.log"; exit 1; }
solana airdrop 5000 >/dev/null

echo ">> [3/5] deploying programs"
for NAME in verifier uscribe_val_consumer uscribe_val_router; do
  echo "   $NAME"
  solana program deploy "target/deploy/$NAME.so" --program-id "target/deploy/$NAME-keypair.json" >/dev/null
done

echo ">> [4/5] bootstrapping (docs/Deployment.md steps 3-9)"
cargo build -p uscribe-ops --release
OPS="$REPO/target/release/uscribe-ops"
export RPC_URL="$RPC"
DEPLOYER="$(solana address)"

# 1-of-1 multisigs with no timelock — fine locally. GOV holds the sensitive
# roles and every upgrade authority; DEV holds the creation roles.
vault_of() { awk '/^  vault/ {print $2}'; }
GOV_VAULT="$("$OPS" deploy-multisig --members "$DEPLOYER" --threshold 1 --time-lock 0 | vault_of)"
DEV_VAULT="$("$OPS" deploy-multisig --members "$DEPLOYER" --threshold 1 --time-lock 0 | vault_of)"
echo "   GOV vault $GOV_VAULT"
echo "   DEV vault $DEV_VAULT"

"$OPS" init-verifier --bar "${BAR:-1}" ${VALIDATORS:+--validators "$VALIDATORS"} \
  ${VALIDATORS_FILE:+--validators-file "$VALIDATORS_FILE"}
"$OPS" init-consumer --offboarder "$GOV_VAULT"
"$OPS" init-router   --retargeter "$GOV_VAULT"

"$OPS" set-owner --program consumer --new-owner "$DEV_VAULT"
"$OPS" set-owner --program router   --new-owner "$DEV_VAULT"
"$OPS" set-owner --program verifier --new-owner "$GOV_VAULT"

for NAME in verifier uscribe_val_consumer uscribe_val_router; do
  ID="$(solana address -k "target/deploy/$NAME-keypair.json")"
  solana program set-upgrade-authority "$ID" --new-upgrade-authority "$GOV_VAULT" \
    --skip-new-upgrade-authority-signer-check >/dev/null
done
echo "   upgrade authorities -> GOV vault"

echo ">> [5/5] funding the governance vault"
solana airdrop 1 "$GOV_VAULT" >/dev/null 2>&1 && echo "   gov vault funded (1 SOL)" \
  || echo "   (airdrop skipped — fund $GOV_VAULT manually if needed)"

"$OPS" status

echo
echo ">> local instance is up (RPC $RPC). Validator running in foreground."
echo "   Feeds/routes are governance actions — create them through Squads"
echo "   (multisig members: $(solana address)), see docs/Deployment.md."
echo "   GOV vault: $GOV_VAULT   DEV vault: $DEV_VAULT"
echo "   ctrl-c here to stop the validator."
wait "$VALIDATOR_PID"
