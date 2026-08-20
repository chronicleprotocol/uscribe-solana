# ChronicleProtocol Solana

A Solana (Anchor) port of *ChronicleProtocol* [uScribe](https://github.com/chronicleprotocol/uscribe), in addition to all other contracts required to implement the *ChronicleProtocol* system on solana. 

## Architecture

The oracle is built around a global [`verifier`](programs/verifier/src/lib.rs) program that is responsible to validating all oracle updates. This program maintains a global config PDA with a validator set stored in the ethereum address format and a `bar` value. All oracle updates must be correctly signed by `bar` validators from the config set. 

The `verifier` program after validating an oracle update forwards the update to the relevant `consumer` which receives the update bytes. The verifier generically forwards the signed payload to consumers, meaning the consumer implementation is left open ended, depending on the oracle requirements. Currently, a (val, age) pair consumer and factory is implemented in this repo, ([consumer](/programs/uscribes/single_val/consumer/src/lib.rs) and [router](/programs/uscribes/single_val/router/src/lib.rs)).

## SDK (Reading Oracles)

The SDK provides two methods for reading:

- Non CPI: reads the router account directly. It returns the copied val/age pair. It gives an error if the router holds no value.

- CPI: calls the router's `read_with_age`. Use this if you prefer the router to do the checks.

## Governance

Contract governance is managed a Squads v4 multisig with in built timelock.

- Council MultiSig: Signers and threshold mirroring the governance safe on evm for *ChronicleProtocol* contracts. Responsible for any operations that might affect operational oracles.

## Build

Requires the Solana toolchain (`cargo-build-sbf`, Anza) and Anchor 1.1.2:

```bash
cargo xtask build          # per-program cargo build-sbf → target/deploy/*.so (SBPF v3)
cargo check --workspace    # host-only typecheck, no Solana toolchain needed
```

## Test

```bash
cargo xtask test           # program suite: LiteSVM + property tests (seconds)
cargo test --workspace     # host-only crates: SDK parsers, digest/ABI properties
cargo xtask localnet       # end-to-end on a throwaway validator, then tear down
```

## Deployment

See [docs/Deployment.md](docs/Deployment.md).

```bash
cargo xtask deploy-multisig --members <K1>,<K2> --threshold 1 --time-lock 0
cargo xtask init-verifier --bar 13 --validators 0x…,0x…
cargo xtask init-consumer
cargo xtask init-router
cargo xtask set-owner --program verifier --new-owner <VAULT>
cargo xtask status
```
