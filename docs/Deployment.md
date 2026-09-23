# Deployment

This document gives the steps for the first deployment of the programs in this
repository.

## Table of Contents

- [Prerequisites](#prerequisites)
- [Environment variables](#environment-variables)
- [1. Program identities](#1-program-identities)
- [2. Build](#2-build)
- [3. Deploy the multisig](#3-deploy-the-multisig)
- [4. Deploy the programs](#4-deploy-the-programs)
- [5. Start the verifier](#5-start-the-verifier)
- [6. Start the consumer factory](#6-start-the-consumer-factory)
- [7. Start the router factory](#7-start-the-router-factory)
- [8. Give the owner roles away](#8-give-the-owner-roles-away)
- [9. Give the upgrade authorities away](#9-give-the-upgrade-authorities-away)
- [10. Check](#10-check)
- [11. Record the build](#11-record-the-build)
- [After the deployment: make an oracle](#after-the-deployment-make-an-oracle)
- [Local rehearsal](#local-rehearsal)

## Prerequisites

- The Solana CLI, or Agave, with `cargo-build-sbf`.
  See [Anza](https://docs.anza.xyz/cli/install).
- Anchor **1.1.2** and a Rust toolchain.
- A **deployer keypair** with SOL.
- The member keys of the multisig.

## Environment variables

Each variable below has a command-line flag with the same name. Set the
variable, or give the flag. The flag wins.

| Variable | Used by | Meaning |
|---|---|---|
| `RPC_URL` | every step | The RPC endpoint. The default is `http://127.0.0.1:8899`. |
| `DEPLOYER_KEYPAIR` | every step | The keypair file that pays and signs. The default is the Solana CLI wallet, `~/.config/solana/id.json`. |
| `MEMBERS` | step 3 | The multisig member keys, with commas between. |
| `THRESHOLD` | step 3 | The number of approvals an execution needs. The default is 1. |
| `TIME_LOCK` | step 3 | The seconds between an approval and an execution. The default is 0. |
| `VALIDATORS` | step 5 | The validator addresses, 20 bytes each, in hex, with commas between. |
| `BAR` | step 5 | The number of signatures a poke needs. The default is 1. |

Set them together at the start. Each step below then needs no flags:

```bash
export RPC_URL=https://api.mainnet-beta.solana.com
export DEPLOYER_KEYPAIR=~/.config/solana/id.json
export MEMBERS=<KEY1>,<KEY2>,<KEY3>,<KEY4>,<KEY5>
export THRESHOLD=3
export TIME_LOCK=86400          # 24 hours
export VALIDATORS=0x…,0x…,0x…
export BAR=13
```

Each step prints the key it signs with:

```
  signer    <PUBKEY>
```

> Read that line before a step you cannot undo. `set-owner` and
> `set-upgrade-authority` give control away. You cannot take it back without
> the help of the new holder.

## 1. Program identities

A program id is a keypair at `target/deploy/<name>-keypair.json`. The ids in
this repository are the staging ids. A new cluster needs new ids:

```bash
for NAME in verifier uscribe_single_val_consumer uscribe_single_val_router; do
  solana-keygen new --no-bip39-passphrase -o "target/deploy/$NAME-keypair.json" --force
done
anchor keys sync   # writes each new id into its `declare_id!`
```

> Keep these files safe until the deployment ends. After that, no other key can
> take the id: the program exists, and only the upgrade authority can change
> it. Skip this section to deploy the existing ids again.

## 2. Build

Deploy the files a release made, so the bytes on chain are the bytes on the
release page. Tag the commit, wait for the `Release` workflow, then download
its `*.so` files into `target/deploy`:

```bash
gh release download v1.2.3 --pattern '*.so' --dir target/deploy
```

For a rehearsal, a local build serves as well:

```bash
cargo xtask build   # writes target/deploy/*.so
```

## 3. Deploy the multisig

Governance is a Squads v4 multisig. Its **vault** at index 0 is the address
that must own the programs.

```bash
cargo xtask deploy-multisig
```

It reads `MEMBERS`, `THRESHOLD` and `TIME_LOCK`. A flag overrides a variable,
which is useful for a staging multisig:

```bash
cargo xtask deploy-multisig --members <KEY1>,<KEY2> --threshold 1 --time-lock 0
```

It prints:

```
  ✓ multisig created (3-of-5, timelock 86400s)
  multisig  <MULTISIG_ADDRESS>
  vault     <VAULT_ADDRESS>   <- use this as owner and upgrade authority
  createKey <CREATE_KEY>
```

Keep the vault address. Steps 8 and 9 need it.

## 4. Deploy the programs

```bash
cargo xtask deploy
```

The deployer is the upgrade authority for now. Step 9 moves it to the vault.

## 5. Start the verifier

This makes the global config and adds the validator set. `initialize` needs
the deployer to be the program upgrade authority. Thus no other key can do it
first.

```bash
cargo xtask init-verifier
```

It reads `BAR` and `VALIDATORS`.

## 6. Start the consumer factory

This binds the consumer factory to the verifier and to the router program.

```bash
cargo xtask init-consumer
```

The command reads all three program ids from `target/deploy`. Thus no address
argument is necessary.

## 7. Start the router factory

```bash
cargo xtask init-router
```

## 8. Give the owner roles away

```bash
export GOV_VAULT=<VAULT_ADDRESS>   # from step 3

for PROGRAM in verifier router; do
  cargo xtask set-owner --program "$PROGRAM" --new-owner "$GOV_VAULT"
done
```

## 9. Give the upgrade authorities away

Do this **last**. Steps 5 to 7 need the deployer to still hold the authority.

```bash
cargo xtask set-upgrade-authority --new-authority $GOV_VAULT
```

On Solana, the holder of the upgrade authority can replace the program code.
Thus it can go around any role inside the program. The upgrade authority must
have the same trust as the owner roles. Use the same governance vault.

## 10. Check

```bash
cargo xtask status
```

It prints each program, its upgrade authority, each owner role and `bar`.
Make sure that:

- each upgrade authority is the governance vault,
- the verifier owner is the governance vault, and `bar` and the validator set
  are correct,
- both factory owners are the governance vault.

## After the deployment: make an oracle

The steps above give an empty system. An oracle needs three more calls. Anyone
can make the first two.

1. `create` on the consumer factory. It makes a consumer at
   `["consumer", creator, nonce]`. The creator must sign.
2. `create` on the router factory. It makes a router at
   `["router", creator, nonce]`, which points at that consumer. The creator
   must sign.
3. `init_router` on the consumer. It sets the router that each poke tells to
   pull.

> Step 3 works **one time only**, and **only the consumer creator** can do it.
> A mistake there needs a new consumer. Read the address twice.

A client then reads the router account alone. It needs no other account.

## 11. Verify the deployment

Build each program in its fixed image at the released tag, and compare with
what the cluster holds:

```bash
git checkout v1.2.3
cargo xtask verify --against "$RPC_URL"
```

Each program must match. The hashes it prints are the ones on the release
page, and the ones a multisig signer compared with the buffer before the
upgrade. Anyone with Docker can repeat the build and get the same numbers.

The repository records no hash of its own programs. The release does.

See [verify/README.md](../verify/README.md).

## Local rehearsal

```bash
cargo xtask e2e --with-squads
```

This starts a validator with Squads v4 from mainnet, deploys the three
programs, and runs the end-to-end test. That test calls the same commands as
steps 3 and 5 to 10 above. Thus a rehearsal tests the runbook itself.
