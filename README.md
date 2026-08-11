# ChronicleProtocol uScribe for Solana

This repository contains the Solana implementation of [Chronicle uScribe](https://github.com/chronicleprotocol/uscribe).
It provides a validator-backed update verifier, a `(value, age)` consumer, a route registry, and a small reader SDK.
The programs use Anchor and are designed for Solana's account and transaction-size limits.

## What this repository does

The system separates update verification from update storage:

1. Off-chain validators sign a message for a feed.
2. A relayer submits the signed message to the verifier.
3. The verifier checks the validator set and signature threshold (`bar`).
4. The verifier calls a consumer with the verified payload.
5. The consumer validates the feed and stores the latest value.
6. Readers follow a route to read the active consumer store.

The verifier does not calculate a price and does not store prices. It verifies that enough configured validators signed the exact message. The consumer interprets the payload.

## Programs and crates

| Path | Purpose |
| --- | --- |
| [`programs/verifier`](programs/verifier) | Global validator registry, `bar`, signature verification, and consumer CPI |
| [`programs/consumers/val`](programs/consumers/val) | Feed factory and `(val, age, proof_uri)` stores |
| [`programs/consumers/val/router`](programs/consumers/val/router) | Routes a feed to its active consumer program and store |
| [`sdk/val-reader`](sdk/val-reader) | Direct and CPI readers for route and value accounts |
| [`crates/consumer-interface`](crates/consumer-interface) | Shared `poke(wat, payload, proof_uri)` CPI ABI |
| [`crates/tests`](crates/tests) | LiteSVM integration tests and property tests |
| [`xtask`](xtask) | Build, localnet, deployment, and operational commands |

## Key concepts

### `wat`

The VAL consumer derives `wat` as `keccak256(feed_name)`. For example, `wat` for `ETH/USD` is the feed identifier used in signed messages, consumer stores, and routes.

### `bar`

`bar` is the global number of distinct validators required for every verified update. It is stored in the verifier config and is not a per-feed setting.

### Validators and relayers

Validators sign messages off-chain. Their Ethereum-style addresses are registered in the verifier.
Relayers are transaction submitters. They are not registered as validators or as a special role. Anyone can relay a message, but the verifier accepts it only when the signatures come from registered validators.

Large signature sets can span several Solana transactions. The verifier uses a `PokeScratch` PDA derived from `["scratch", payer, wat]` to collect signatures for one relayer and one feed. The account is created on first use, reused for later updates, and reset by `poke_open`.

### Consumer trust boundary

The verifier is generic. A relayer supplies `consumer_program` and `consumer_store` to `poke_finalize`.
The official VAL consumer binds its factory and stores to the deployed verifier config, then checks the verifier PDA and `wat` on every poke.
The verifier does not make arbitrary consumer programs canonical. The router and governance-controlled program identities define the canonical read path.

## Governance

Contract governance uses a Squads v4 multisig with an optional timelock.
The governance vault should own:

- The verifier, consumer, and router owner roles.
- The upgrade authority for all three programs.

The owner controls validator membership, `bar`, feed retirement, route ownership, and role handover.
Program upgrades can replace all in-program logic, so the upgrade authority must be at least as trusted as the owner.

## Workflows

### 1. Configure the global verifier

The deployer first initializes the verifier while it is still the program upgrade authority.
It then adds validators. Consumer and router factories are initialized against the deployed verifier.
Ownership and upgrade authority move to the governance vault only after bootstrap is complete.

```mermaid
flowchart TD
    A[Deploy program identities] --> B[Build and deploy verifier]
    B --> C[verifier.initialize<br/>owner = deployer<br/>bar = threshold]
    C --> D[verifier.lift<br/>register validator addresses]
    D --> E[Initialize VAL consumer factory]
    E --> F[Bind verifier program and config]
    F --> G[Initialize router factory]
    G --> H[Transfer owner roles to governance vault]
    H --> I[Transfer program upgrade authority to governance vault]
    I --> J[Verify owners, upgrade authorities,<br/>validators, and bar]
```

### 2. Verify and settle an `ETH/USD` poke

Validators sign the same digest off-chain. The relayer sends the payload and signatures.
The verifier checks the message and threshold, then signs the CPI into the official VAL consumer.
The consumer stores the value, and the router exposes the store to readers.

```mermaid
flowchart LR
    subgraph OFF["Off-chain"]
        P["ETH/USD feed<br/>wat = keccak256(ETH/USD)"]
        M["Payload<br/>age + val + proof URI"]
        V1["Validator 1"]
        V2["Validator 2"]
        VN["Validator N"]
        R["Relayer"]
        P --> M
        M --> V1
        M --> V2
        M --> VN
        V1 -->|"sign digest"| R
        V2 -->|"sign digest"| R
        VN -->|"sign digest"| R
    end

    subgraph ON["On-chain"]
        S["PokeScratch PDA<br/>payer + wat"]
        G["Global verifier config<br/>validator set + bar"]
        VF["Verifier<br/>open / accumulate / finalize"]
        C["VAL consumer<br/>official program"]
        ST["ETH/USD ValStore<br/>wat + val + age"]
        RT["Router route<br/>wat to program + store"]
        RD["Reader or SDK"]
    end

    R -->|"poke_open(wat, digest)"| S
    R -->|"signatures in batches"| VF
    VF --> S
    S --> G
    G -->|"verify signers and bar"| VF
    R -->|"poke_finalize(wat, payload, proof_uri)"| VF
    VF -->|"config PDA-signed CPI"| C
    C -->|"check verifier config, wat, and age"| ST
    RT --> ST
    RD --> RT
    RD --> ST
```

The verifier digest binds the scheme, `wat`, payload, and proof URI.
The VAL consumer rejects wrong feed IDs, malformed payloads, stale ages, unauthorized callers, and offboarded feeds.

## Build

Install the Solana toolchain, `cargo-build-sbf`, Anchor 1.1.2, and Rust.

```bash
cargo xtask build          # Build deployable SBPF binaries
cargo check --workspace    # Host-only type check
```

## Test

```bash
cargo test --workspace     # Host tests, SDK tests, and property tests
cargo xtask test           # LiteSVM program and integration tests
cargo xtask localnet       # Deploy and test on a temporary validator
```

Some integration tests require program binaries in `target/deploy`; run `cargo xtask build` first.

## Deployment

See [docs/Deployment.md](docs/Deployment.md) for the complete deployment procedure.

Typical bootstrap commands are:

```bash
cargo xtask deploy-multisig --members <K1>,<K2> --threshold 1 --time-lock 0
cargo xtask deploy
cargo xtask init-verifier --bar 13 --validators 0x...,0x...
cargo xtask init-consumer
cargo xtask init-router
cargo xtask set-owner --program verifier --new-owner <VAULT>
cargo xtask status
```
