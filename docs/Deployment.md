# Deployment

How to deploy the tuple of programs that comprise a uScribe Solana deployment:
`verifier`, `uscribe_val_consumer` (feed factory), `uscribe_val_router` (route
factory), plus the Squads v4 multisig that governs them.

Everything below is copy-paste; the only judgment calls are the environment
variables.

## Table of Contents

- [Prerequisites](#prerequisites)
- [Environment Variables](#environment-variables)
- [1. Program identities](#1-program-identities)
- [2. Build](#2-build)
- [3. Deploy the programs](#3-deploy-the-programs)
- [4. Bootstrap (`init-stage`)](#4-bootstrap-init-stage)
- [5. Feeds and routes](#5-feeds-and-routes)
- [6. Day-2 governance operations](#6-day-2-governance-operations)
- [Local rehearsal](#local-rehearsal)

## Prerequisites

- Solana CLI / Agave with `cargo-build-sbf` (install via
  [Anza](https://docs.anza.xyz/cli/install)), Anchor **0.31**, node + yarn.
- A funded **deployer keypair**. Deploying three programs costs rent
  proportional to the binaries (~0.3 MB each → roughly 2.5 SOL each for
  ProgramData); the bootstrap steps are comparatively free.

```bash
yarn install
```

## Environment Variables

Used by every script below (raw `solana` commands take `-u`/`-k` instead):

- `RPC_URL`: the cluster RPC, e.g. `https://api.devnet.solana.com`
- `DEPLOYER_KEYPAIR`: path to the deployer keypair file
  (default `~/.config/solana/id.json`)

```bash
export RPC_URL="https://api.devnet.solana.com"
export DEPLOYER_KEYPAIR="$HOME/.config/solana/id.json"
```

## 1. Program identities

A Solana program's id **is** a keypair: `target/deploy/<name>-keypair.json`.
The repo's committed ids are the staging ones; a fresh deployment on a new
cluster mints fresh identities:

```bash
for NAME in verifier uscribe_val_consumer uscribe_val_router; do
  solana-keygen new --no-bip39-passphrase -o "target/deploy/$NAME-keypair.json" --force
done
anchor keys sync   # rewrites each declare_id! from the keypairs
```

> Guard these keypair files until deployment is done (afterwards the id can no
> longer be hijacked — the program exists and only the upgrade authority can
> change it). Skip this section entirely to redeploy the existing identities.

## 2. Build

IDLs first (the scripts load them from `target/idl`), then the deployable
`.so`s. `build.sh` builds each program in isolation (bounds memory) and emits
SBPF **v3** — a plain `anchor build` produces v0 binaries current validators
refuse to deploy.

```bash
mkdir -p target/idl
for NAME in verifier uscribe_val_consumer uscribe_val_router; do
  anchor idl build -p "$NAME" --skip-lint -o "target/idl/$NAME.json"
done
./build.sh
```

## 3. Deploy the programs

```bash
for NAME in verifier uscribe_val_consumer uscribe_val_router; do
  solana program deploy "target/deploy/$NAME.so" \
    --program-id "target/deploy/$NAME-keypair.json" \
    -u "$RPC_URL" -k "$DEPLOYER_KEYPAIR"
done
```

The deployer is the initial **upgrade authority**; the bootstrap hands it to
governance.

## 4. Bootstrap (`init-stage`)

One idempotent script initializes everything on-chain. Every step checks state
first, so it is safe to re-run after a partial failure.

Additional environment variables:

- `VALIDATORS` (**required**): comma-separated `0x…` 20-byte ECDSA validator
  addresses. No two may share their first byte (the registry slot is
  `addr[0]`).
- `BAR`: signature threshold per poke (default `1`)
- `DEVS`: comma-separated base58 pubkeys of the other multisig members — the
  deployer is always included (default: none)
- `THRESHOLD`: multisig approvals required (default `1`)
- `TIME_LOCK`: multisig timelock in seconds (default `0`)
- `MULTISIG_ADDRESS`: reuse an existing Squads multisig instead of creating one
- `SKIP_AUTHORITY_TRANSFER`: set to keep the upgrade authority with the
  deployer (testing only)
- `OUT_DIR`: write the chronicles config JSONs here instead of stdout, e.g.
  `../chronicles/solana/stage/solana-devnet`

```bash
VALIDATORS=0x… DEVS=… THRESHOLD=1 TIME_LOCK=0 \
OUT_DIR=../chronicles/solana/stage/solana-devnet \
yarn init-stage
```

What it does, in order:

1. Creates (or reuses) the **Squads v4 multisig**; its **vault PDA** is the
   governance identity everywhere below.
2. `verifier.initialize(owner = deployer, BAR)`, `lift(VALIDATORS)`, then
   `set_owner(vault)` — validators are seeded before governance takes over.
3. `val.init_factory(owner = deployer, offboarder = vault)` — the deployer
   mints feeds; only governance can offboard one.
4. `router.init_factory(owner = deployer, retargeter = vault)` — the deployer
   mints routes; only governance can retarget a live one.
5. Transfers the **upgrade authority** of all three programs to the vault.
6. Prints (or writes) the chronicles config JSONs and the follow-up checklist.

Resulting role matrix:

| | owner | second role | upgrade authority |
|---|---|---|---|
| verifier | vault | — | vault |
| consumer factory | deployer | offboarder = vault | vault |
| route factory | deployer | retargeter = vault | vault |

> The vault needs a little SOL before it can pay rent inside
> governance-executed transactions: `solana transfer <VAULT> 0.1 …`.

## 5. Feeds and routes

Create a feed (a `ValStore` child): the factory owner calls the consumer's
`create(name, wat)` with `wat = keccak256(name)` — see the create step in
[scripts/e2e.ts](../scripts/e2e.ts) for the exact account list. The `Created`
event (and the printed address) names the new store.

Mint its route (plain owner action, deployer signs; omit `ROUTE_INDEX` to mint
at the factory counter):

```bash
MULTISIG_ADDRESS=… FEED=ETH/USD STORE=<VALSTORE_ADDRESS> yarn gov-route
```

## 6. Governance operations

All three go through the Squads vault: proposal → approvals → timelock →
execute. The scripts drive the full lifecycle and need `MULTISIG_ADDRESS` plus
a member keypair in `DEPLOYER_KEYPAIR`.

**Retarget a live route** (data-model migration — deploy the new consumer,
create its feeds, then flip the route atomically):

```bash
MULTISIG_ADDRESS=… FEED=ETH/USD ROUTE_INDEX=0 STORE=<NEW_STORE> yarn gov-route
```

**Transfer an owner role**:

```bash
MULTISIG_ADDRESS=… PROGRAM=uscribe_val_router NEW_OWNER=<PUBKEY> yarn gov-set-owner
```

**Upgrade a program** (rebuild first with `./build.sh`; the script
write-buffers the new binary, hands the buffer to the vault, extends
ProgramData if the binary grew, and executes the loader `Upgrade` through
governance):

```bash
MULTISIG_ADDRESS=… PROGRAM=uscribe_val_consumer yarn gov-upgrade
```

## Local

Both stand up a fresh validator with the real Squads v4 program cloned from
mainnet.

```bash
./scripts/localnet.sh        # full e2e test: deploy, govern, poke, read, upgrade
./scripts/localnet-init.sh   # persistent local instance (validator left running)
```
