# Deployment

This document describes the initial deployment of the programs defined in this repo.

## Table of Contents

- [Prerequisites](#prerequisites)
- [Environment Variables](#environment-variables)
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
- [Local rehearsal](#local-rehearsal)

## Prerequisites

- Solana CLI / Agave with `cargo-build-sbf` ([Anza](https://docs.anza.xyz/cli/install)),
  Anchor **1.1.2**, and a Rust toolchain.
- A funded **deployer keypair**.
- The member pubkeys for each multisig.

## Environment Variables

- `RPC_URL`: The rpc url of a solana node
- `VALIDATORS`: Comma separated list of ethereum addresses of the validators used to sign poke messages.
- `BAR`: Threshold number of required signers for poke updates.
- `SIGNERS`: Set of signer addresses comma separated that should own the squads multisig.
- `DEPLOYER_KEYPAIR`: A funded keypair used to pay rent on the deployed
  programs, and the signer for every step below. Defaults to the Solana CLI
  wallet, `~/.config/solana/id.json`.

Each command prints the key it resolved:

```bash
cargo xtask status     # prints:  signer    <PUBKEY>
```

> Check that `signer` before an irreversible step. `set-owner` and
> `set-upgrade-authority` hand control away, and neither can be taken back
> without the new holder's cooperation.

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

```bash
cargo xtask build   # → target/deploy/*.so
```

## 3. Deploy the multisigs

Governance is a Squads v4 multisig; its **vault** (index 0) is the address that
should own the verifier.

```bash
# production: 3-of-5 with a 24h timelock
cargo xtask deploy-multisig \
  --members <KEY1>,<KEY2>,<KEY3>,<KEY4>,<KEY5> \
  --threshold 3 \
  --time-lock 86400

# stage: 1-of-2, no timelock — fast iteration
cargo xtask deploy-multisig --members <KEY1>,<KEY2> --threshold 1 --time-lock 0
```

Will Print:

```
  ✓ multisig created (3-of-5, timelock 86400s)
  multisig  <MULTISIG_ADDRESS>
  vault     <VAULT_ADDRESS>
  createKey <CREATE_KEY>
```

Export the vault address as `GOV_VAULT_ADDRESS`

## 4. Deploy the programs

```bash
cargo xtask deploy
```

The deployer is the upgrade authority for now; step 9 moves it to the vault.

## 5. Initialize the verifier

Creates the global config and lifts the validator set. `initialize` is gated on
the deployer being the program's upgrade authority, so it cannot be front-run.

```bash
cargo xtask init-verifier --bar $BAR --validators $VALIDATORS
```

## 6. Initialize the consumer factory

Binds the consumer factory to the verifier deployed above.

```bash
cargo xtask init-consumer
```

The verifier address does not need to be provided here as the script can derive it from the keypair used to deploy the verifier.

## 7. Initialize the router factory

```bash
cargo xtask init-router
```

## 8. Hand over ownership

```bash
cargo xtask set-owner --program verifier --new-owner $GOV_VAULT_ADDRESS
cargo xtask set-owner --program consumer --new-owner $GOV_VAULT_ADDRESS
cargo xtask set-owner --program router   --new-owner $GOV_VAULT_ADDRESS
```

## 9. Hand over the upgrade authorities

Do this **last**: the bootstrap instructions in steps 5–7 require the deployer
to still hold it.

```bash
cargo xtask set-upgrade-authority --new-authority <GOV_VAULT_ADDRESS>
```

On Solana whoever can upgrade a program can replace its code and so bypass any
in-program role. The upgrade authority must therefore be at least as trusted as
the owner roles — the same governance vault.

## 10. Verify

```bash
cargo xtask status
```

Prints each program's deployment state and upgrade authority, plus every role
holder and the current `bar`. Check that:

- every upgrade authority is the governance vault,
- the verifier owner is the governance vault, and `bar` / `validators` are correct,
- both factory owners are the governance vault.

## Local rehearsal

`cargo xtask localnet` boots a validator with Squads v4 cloned from mainnet,
deploys all three programs, and runs the end-to-end smoke test (create, poke,
read, offboard and onboard). Use it to rehearse before touching devnet or mainnet.
