# Deployment

How to stand up a uScribe Solana deployment: the `verifier`, the
`uscribe_val_consumer` (feed factory), the `uscribe_val_router` (route
factory), and the Squads v4 multisigs.

## Table of Contents

- [Prerequisites](#prerequisites)
- [Environment](#environment)
- [1. Program identities](#1-program-identities)
- [2. Build](#2-build)
- [3. Deploy the multisigs](#3-deploy-the-multisigs)
- [4. Deploy the programs](#4-deploy-the-programs)
- [5. Initialize the verifier](#5-initialize-the-verifier)
- [6. Initialize the consumer factory](#6-initialize-the-consumer-factory)
- [7. Initialize the router factory](#7-initialize-the-router-factory)
- [8. Hand over ownership](#8-hand-over-ownership)
- [9. Hand over the upgrade authorities](#9-hand-over-the-upgrade-authorities)
- [10. Verify](#10-verify)
- [After deployment](#after-deployment)
- [Local rehearsal](#local-rehearsal)

## Prerequisites

- Solana CLI / Agave with `cargo-build-sbf` ([Anza](https://docs.anza.xyz/cli/install)),
  Anchor **0.31**, and a Rust toolchain.
- A funded **deployer keypair**. Deploying three programs costs rent
  proportional to the binaries.
- The member pubkeys for each multisig.

## Environment

Read by every `uscribe-ops` command (raw `solana` commands take `-u` / `-k`):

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
> longer be hijacked: the program exists and only the upgrade authority can
> change it). Skip this section entirely to redeploy the existing identities.

## 2. Build

`build.sh` builds each program in isolation (bounds memory) and emits SBPF
**v3** — a plain `anchor build` produces v0 binaries current validators refuse
to deploy.

```bash
./build.sh                              # → target/deploy/*.so
cargo build -p uscribe-ops --release    # the deployment tool
alias ops="$PWD/target/release/uscribe-ops"
```

## 3. Deploy the multisigs

Governance is a Squads v4 multisig; its **vault** (index 0) is the address that
ends up owning everything. Create one per environment — production and stage
are separate multisigs with separate members.

```bash
# production: 3-of-5 with a 24h timelock
ops deploy-multisig \
  --members <KEY1>,<KEY2>,<KEY3>,<KEY4>,<KEY5> \
  --threshold 3 \
  --time-lock 86400

# stage: 1-of-2, no timelock — fast iteration
ops deploy-multisig --members <KEY1>,<KEY2> --threshold 1 --time-lock 0
```

Each prints:

```
  ✓ multisig created (3-of-5, timelock 86400s)
  multisig  <MULTISIG_ADDRESS>
  vault     <VAULT_ADDRESS>   <- use this as owner / upgrade authority
  createKey <CREATE_KEY>
```

Record all three. **The vault is what you hand ownership to**; the multisig
address is what you open in the [Squads app](https://app.squads.so). Fund the
vault with a little SOL — it pays rent inside any transaction it later executes.

> Roles are deliberately split, so decide up front which key gets which: the
> **owner** creates feeds/routes, the **offboarder** retires feeds, and the
> **retargeter** flips live routes. Production should point the sensitive ones
> (verifier owner, offboarder, retargeter) at the governance vault.

## 4. Deploy the programs

```bash
for NAME in verifier uscribe_val_consumer uscribe_val_router; do
  solana program deploy "target/deploy/$NAME.so" \
    --program-id "target/deploy/$NAME-keypair.json" \
    -u "$RPC_URL" -k "$DEPLOYER_KEYPAIR"
done
```

The deployer is the upgrade authority for now; step 9 moves it to the vault.

## 5. Initialize the verifier

Creates the global config and lifts the validator set. `initialize` is gated on
the deployer being the program's upgrade authority, so it cannot be front-run.

```bash
ops init-verifier --bar 13 --validators 0xabc…,0xdef…
# or:  ops init-verifier --bar 13 --validators-file validators.json
```

`--bar` is how many distinct validator signatures a poke needs. Validator
addresses are EVM-style 20-byte addresses and **no two may share their first
byte** (that byte is the registry slot); the command refuses the set otherwise.

The owner starts as the deployer so the later steps can run; step 8 hands it
over.

## 6. Initialize the consumer factory

Binds the feed factory to the verifier deployed above — the verifier is passed
as *accounts*, so no id is compiled into the program.

```bash
ops init-consumer --offboarder <GOV_VAULT_ADDRESS>
```

The offboarder can retire a feed (zero its value and stop pokes) and is a
separate role from the owner, so point it at governance.

## 7. Initialize the router factory

```bash
ops init-router --retargeter <GOV_VAULT_ADDRESS>
```

The retargeter is the only key that can flip a live route to a different
consumer — that moves every reader at once, so it belongs to governance.

## 8. Hand over ownership

Signed by the *current* owner (the deployer), so run it before handing the
upgrade authority over.

```bash
ops set-owner --program verifier --new-owner <GOV_VAULT_ADDRESS>
ops set-owner --program consumer --new-owner <DEV_VAULT_OR_OPS_KEY>
ops set-owner --program router   --new-owner <DEV_VAULT_OR_OPS_KEY>
```

The verifier owner controls the validator set and `bar`, so it should be
governance. The factory owners only mint feeds and routes — a day-to-day ops
key or a lighter-weight multisig is reasonable there.

## 9. Hand over the upgrade authorities

Do this **last**: the bootstrap instructions in steps 5–7 require the deployer
to still hold it.

```bash
for NAME in verifier uscribe_val_consumer uscribe_val_router; do
  ID=$(solana address -k "target/deploy/$NAME-keypair.json")
  solana program set-upgrade-authority "$ID" \
    --new-upgrade-authority <GOV_VAULT_ADDRESS> \
    --skip-new-upgrade-authority-signer-check \
    -u "$RPC_URL" -k "$DEPLOYER_KEYPAIR"
done
```

On Solana whoever can upgrade a program can bypass any in-program role, so the
upgrade authority must be at least as trusted as the owner roles.

## 10. Verify

```bash
ops status
```

Prints each program's deployment state and upgrade authority, plus every role
holder and the current `bar`. Check that:

- every upgrade authority is the governance vault,
- the verifier owner is the governance vault, and `bar` is what you intended,
- the offboarder and retargeter are the governance vault,
- the factory owners are the keys you meant.

## After deployment

Everything from here is a governance action executed from the
[Squads app](https://app.squads.so) (or any Squads client) as a vault
transaction, so it is deliberately not scripted here:

| Action | Instruction | Role |
|---|---|---|
| Create a feed | `uscribe_val_consumer::create(name)` | factory owner |
| Create a route | `uscribe_val_router::create(wat)` | router owner |
| Point a route elsewhere | `uscribe_val_router::set_target` | retargeter |
| Retire / restore a feed | `uscribe_val_consumer::offboard` / `onboard` | offboarder |
| Change the validator set | `verifier::lift` / `drop` / `set_bar` | verifier owner |
| Rotate a role | `set_owner` / `set_offboarder` / `set_retargeter` | that role |
| Upgrade a program | BPF loader `Upgrade` | upgrade authority |

Reading a deployed feed needs no tooling at all — follow the route to its store
and parse the val/age prefix (`sdk/val-reader`, or `ops read --route-index N`
for a quick check).

## Local rehearsal

`./scripts/localnet.sh` boots a validator with Squads v4 cloned from mainnet,
deploys all three programs, and runs the end-to-end smoke test (feed, poke,
read, offboard/onboard). Use it to rehearse before touching devnet or mainnet.
