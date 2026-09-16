# ChronicleProtocol Solana

A Solana (Anchor) port of *ChronicleProtocol* [uScribe](https://github.com/chronicleprotocol/uscribe), in addition to all other contracts required to implement the *ChronicleProtocol* system on solana. 

## Architecture

The oracle is built around a global [`verifier`](programs/verifier/src/lib.rs) program that is responsible to validating all oracle updates. This program maintains a global config PDA with a validator set stored in the ethereum address format and a `bar` value. All oracle updates must be correctly signed by `bar` validators from the config set. 

The `verifier` program after validating an oracle update forwards the update to the relevant `consumer` which receives the update bytes. The verifier generically forwards the signed payload to consumers, meaning the consumer implementation is left open ended, depending on the oracle requirements. Currently, a (val, age) pair consumer and factory is implemented in this repo, ([consumer](/programs/uscribes/single_val/consumer/src/lib.rs) and [router](/programs/uscribes/single_val/router/src/lib.rs)).

The forward is a CPI signed by the verifier's *poke authority*, the PDA `["poke", keccak(wat ++ keccak(payload) ++ keccak(proof_uri))]` over the poke arguments. A consumer recomputes that digest from the arguments it receives and requires that PDA as the signer. It needs no knowledge of how the validators signed. Solana passes a signer flag on through CPI, so a program the verifier pokes could otherwise pass a fixed authority on to another consumer with a payload of its own. An authority derived from the digest is worth nothing away from its message. See the [consumer interface](crates/consumer-interface/src/lib.rs).

The existing (val,age) `consumer` is also paired with a `router` which is the contract that should be read by the client. The `router` has a the `consumer` it reads from set in config, with this value being updatable by an owner. The `consumer` implementation also has its respective `router` stored and when poked it will call `pull` on the router such that the `router` and `consumer` are always in-sync. This mechanism allows for two consumers to be poked in parallel, representing the current and upgraded data model for testing. Once required the `router` can be pointed at the new `consumer` without any changes required by those reading from the `router` as an oracle. Since the `router` always stores the current (val,age) pair itself, a reader of the oracle only needs to reference the `router` in a transaction that reads the oracle and so requires no awareness of the current `consumer`.


## SDK (Reading Oracles)

The SDK provides two methods for reading:

- Non CPI: reads the router account directly. It returns the copied val/age pair. It gives an error if the router holds no value.

- CPI: calls the router's `read_with_age`. Use this if you prefer the router to do the checks.

See [sdk/val-reader/Integration.md](sdk/val-reader/Integration.md) for docs on SDK usage.

The SDK is [MIT](sdk/val-reader/LICENSE), so a program that reads a Chronicle
oracle carries no licence obligation from it. The programs in this repo are
[BUSL 1.1](LICENSE).

## Governance

Contract governance is managed a Squads v4 multisig with in built timelock.

- Council MultiSig: Signers and threshold mirroring the governance safe on evm for *ChronicleProtocol* contracts. Responsible for any operations that might affect operational oracles.

## Build

The repository pins Rust, Agave, `cargo-build-sbf`, platform-tools, and Anchor in
`verify/manifest.toml`. Install those exact versions; xtask fails early when
the active tools differ.

```bash
cargo xtask build          # per-program cargo build-sbf → target/deploy/*.so (SBPF v3)
cargo check --workspace    # host-only typecheck, no Solana toolchain needed
```

## Test

```bash
cargo xtask test           # program suite: LiteSVM + property tests (seconds)
cargo test --workspace     # host-only crates: SDK parsers, digest/ABI properties
cargo xtask e2e            # end-to-end on a throwaway validator it boots itself
```

The end-to-end test boots its own validator, tears it down after, and needs
no mainnet. It uses an ephemeral wallet and an available RPC port. To additionally exercise Squads multisig
creation by cloning its program and config from mainnet:

```bash
cargo xtask e2e --with-squads
```

There is also an optional integration test against the API providing ECSDA
signatures. It runs against a local deploy, started independently:

```bash
# In terminal 1
solana-test-validator --reset

# In terminal 2, expects API on localhost
cargo xtask deploy && cargo xtask integration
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
