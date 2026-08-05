# ChronicleProtocol Solana

- modify to use the bip location and passphrase for deployments

A Solana (Anchor) port of *ChronicleProtocol* [uScribe](https://github.com/chronicleprotocol/uscribe), in addition to all other contracts required to implement the *ChronicleProtocol* system on solana. 

## Architecture

The oracle is built around a global [`verifier`](programs/verifier/src/verify.rs) program that is responsible to validating all oracle updates. This program maintains a global config PDA with a validator set stored in the ethereum address format and a `bar` value. All oracle updates must be correctly signed by `bar` validators from the config set. 

The `verifier` program after validating an oracle update forwards the update to the relevant `consumer` which receives the update bytes. The verifier generically forwards the signed payload to consumers, meaning the consumer implementation is left open ended, depending on the oracle requirements. Currently, a (val, age) pair consumer and factory is implemented in this repo, ([consumer](/programs/consumers/val/src/lib.rs)).

## SDK (Reading Oracles)

All oracles implemented within this repo will operate using a router pattern. An [SDK](/sdk/val-reader/src/lib.rs) is provided to read updates from the (val,age) pair oracles. This SDK provides two methods for reading.

- Non CPI: A CPI free method, that parses the storage of both the router and the consumer directly, requires the router and consumer accounts to be provided. The val, age pair stored in the consumer will be returned and the pointing of the router to the provided consumer will also be validated. 

- CPI: A CPI interface to read the val age pair from a router.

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
