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
  Anchor **1.1.2**, and a Rust toolchain.
- A funded **deployer keypair**. Deploying three programs costs rent
  proportional to the binaries.
- The member pubkeys for each multisig.

## Environment

Read by every deployment command (raw `solana` commands take `-u` / `-k`):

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

`cargo xtask build` builds each program in isolation (bounds memory) and emits SBPF
**v3** — a plain `anchor build` produces v0 binaries current validators refuse
to deploy.

```bash
cargo xtask build   # → target/deploy/*.so
```

Every command below is `cargo xtask …`, run from the repo — the same entry
point as the development tasks, so there is no separate tool to build.

## 3. Deploy the multisigs

Governance is a Squads v4 multisig; its **vault** (index 0) is the address that
ends up owning everything. Create one per environment — production and stage
are separate multisigs with separate members.

```bash
# production: 3-of-5 with a 24h timelock
cargo xtask deploy-multisig \
  --members <KEY1>,<KEY2>,<KEY3>,<KEY4>,<KEY5> \
  --threshold 3 \
  --time-lock 86400

# stage: 1-of-2, no timelock — fast iteration
cargo xtask deploy-multisig --members <KEY1>,<KEY2> --threshold 1 --time-lock 0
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

> Every program has exactly one role, `owner`, and all three should be the
> governance vault:
>
> - **verifier owner** — the validator set and `bar`
> - **consumer owner** — retires and revives feeds
> - **router owner** — repoints live routes
>
> Minting feeds and routes is **permissionless**: anyone may create one and pay
> its rent. That is safe because a new feed is inert — publishing a price needs
> `bar` validator signatures over its `wat` — and an existing route can only be
> repointed by the owner.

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
cargo xtask init-verifier --bar 13 --validators 0xabc…,0xdef…
# or:  cargo xtask init-verifier --bar 13 --validators-file validators.json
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
cargo xtask init-consumer
```

The owner starts as the deployer; step 8 hands it to governance. Creating feeds
needs no role at all.

## 7. Initialize the router factory

```bash
cargo xtask init-router
```

Repointing a live route moves every reader at once, so it stays with the owner.
Creating a route needs no role.

## 8. Hand over ownership

Signed by the *current* owner (the deployer), so run it before handing the
upgrade authority over.

```bash
cargo xtask set-owner --program verifier --new-owner <GOV_VAULT_ADDRESS>
cargo xtask set-owner --program consumer --new-owner <GOV_VAULT_ADDRESS>
cargo xtask set-owner --program router   --new-owner <GOV_VAULT_ADDRESS>
```

All three owner roles carry real power — the validator set and `bar` on the
verifier, retirement on the consumer, repointing on the router — so all three
belong to governance. Nothing routine depends on them: minting stays open.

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
cargo xtask status
```

Prints each program's deployment state and upgrade authority, plus every role
holder and the current `bar`. Check that:

- every upgrade authority is the governance vault,
- the verifier owner is the governance vault, and `bar` is what you intended,
- both factory owners are the governance vault.

## After deployment

Everything from here is a governance action executed from the
[Squads app](https://app.squads.so) (or any Squads client) as a vault
transaction, so it is deliberately not scripted here:

| Action | Instruction | Role |
|---|---|---|
| Mint a feed | `uscribe_val_consumer::create(name)` | anyone (pays rent) |
| Mint a route | `uscribe_val_router::create(wat)` | anyone (pays rent) |
| Point a route elsewhere | `uscribe_val_router::set_consumer` | router owner |
| Retire / restore a feed | `uscribe_val_consumer::offboard` / `onboard` | consumer owner |
| Change the validator set | `verifier::lift` / `drop` / `set_bar` | verifier owner |
| Rotate the owner | `set_owner` | owner |
| Upgrade a program | BPF loader `Upgrade` | upgrade authority |

Reading a deployed feed needs no tooling at all — follow the route to its store
and parse the val/age prefix (`sdk/val-reader`, or `cargo xtask read --route-index N`
for a quick check).

## Local rehearsal

`cargo xtask localnet` boots a validator with Squads v4 cloned from mainnet,
deploys all three programs, and runs the end-to-end smoke test (feed, poke,
read, offboard/onboard). Use it to rehearse before touching devnet or mainnet.
