#!/usr/bin/env bash
#
# Stand up a full local deployment and regenerate the chronicles configs for
# local/solana-local:
#
#   build .so → start validator (Squads cloned from mainnet) → deploy the three
#   programs → run scripts/init-local.ts (two multisigs, ETH/USD feed + route,
#   ownership handover, upgrade-authority transfer, write chronicles JSON) →
#   fund the governance vault so `chro-sol gov hc` passes.
#
# The validator is left RUNNING in the foreground (ctrl-c to stop). Run
# chro-sol from another terminal:
#     chro-sol cc local --chronicles ../chronicles
#
# Usage:  ./scripts/localnet-init.sh              # full run
#         SKIP_BUILD=1 ./scripts/localnet-init.sh # reuse existing target/deploy/*.so
#
# Requires: solana 4.x/Agave, anchor 0.31, node/yarn, and internet (once) to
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
yarn install --silent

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
PROGRAM_CONFIG="$(node -e 'console.log(require("@sqds/multisig").getProgramConfigPda({})[0].toBase58())')"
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

echo ">> [4/5] bootstrap + chronicles (init-local.ts)"
RPC_URL="$RPC" OUT_DIR="$CHRONICLES/solana/local/solana-local" \
  npx ts-node scripts/init-local.ts

# Cosmetic (lets `gov hc` pass); never let a hiccup here tear down the instance.
echo ">> [5/5] funding the governance vault (so gov hc passes)"
if GOV_JSON="$CHRONICLES/solana/local/solana-local/ChronicleGovernance_Multisig.json" \
   GOV_VAULT="$(OUT="$CHRONICLES/solana/local/solana-local/ChronicleGovernance_Multisig.json" node -e 'console.log(JSON.parse(require("fs").readFileSync(process.env.OUT)).IMultisig.vault)' 2>/dev/null)" \
   && [[ -n "${GOV_VAULT:-}" ]] && solana airdrop 1 "$GOV_VAULT" >/dev/null 2>&1; then
  echo "   gov vault $GOV_VAULT funded (1 SOL)"
else
  echo "   (skipped — fund the gov vault manually if you want gov hc to pass)"
fi

echo
echo ">> local instance is up (RPC $RPC). Validator running in foreground."
echo "   In another terminal:"
echo "     chro-sol sanity local --chronicles $CHRONICLES"
echo "     chro-sol cc     local --chronicles $CHRONICLES"
echo "     chro-sol gov hc local --chronicles $CHRONICLES"
echo "   ctrl-c here to stop the validator."
wait "$VALIDATOR_PID"
