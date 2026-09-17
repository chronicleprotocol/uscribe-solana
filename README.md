# uScribe-solana

A Solana (Anchor) port of _ChronicleProtocol_'s [uScribe](https://github.com/chronicleprotocol/uscribe).

## Architecture

The `uScribe` oracle is built around a global [`verifier`](programs/verifier/src/lib.rs)
program that is responsible for validating all oracle updates.

This program maintains a global config PDA with a validator set stored in the
Ethereum address format and a `bar` value. All oracle updates, called `pokes`,
must be signed by `bar` validators from the config set.

The forward is a CPI signed by the verifier's *poke authority*, the PDA `["poke", keccak(wat ++ keccak(payload) ++ keccak(proof_uri))]` over the poke arguments. A consumer recomputes that digest from the arguments it receives and requires that PDA as the signer. It needs no knowledge of how the validators signed. Solana passes a signer flag on through CPI, so a program the verifier pokes could otherwise pass a fixed authority on to another consumer with a payload of its own. An authority derived from the digest is worth nothing away from its message. See the [consumer interface](crates/consumer-interface/src/lib.rs).

The existing (val,age) `consumer` is also paired with a `router` which is the contract that should be read by the client. The `router` has a the `consumer` it reads from set in config, with this value being updatable by an owner. The `consumer` implementation also has its respective `router` stored and when poked it will call `pull` on the router such that the `router` and `consumer` are always in-sync. This mechanism allows for two consumers to be poked in parallel, representing the current and upgraded data model for testing. Once required the `router` can be pointed at the new `consumer` without any changes required by those reading from the `router` as an oracle. Since the `router` always stores the current (val,age) pair itself, a reader of the oracle only needs to reference the `router` in a transaction that reads the oracle and so requires no awareness of the current `consumer`.

### Consumers

The `consumer` programs receive verified payloads from the `verifier` to to
update its state. Importantly, the `consumer` is still required to validate the
payload's sanity and validity, eg to prevent replay attacks.

Each `consumer` must have a `router` program from which customers read, allowing
the separation of customer integration from the payload validation logic.

The `consumer` and `router` each manage their counterparts sovereignly. During a
`consumer`'s `poke` it requests its `router` to update its state using their
`consumer`. This mechanism allows for two `consumers`, each aiming to control the
same `router`, in parallel. However, it's the `router`'s decision from which
`consumer` it pulls its state.

Updating multiple `consumers` for the same `router` reduces risks during
`consumer` upgrades.

## Customer SDK

The SDK provides two methods for reading from a `router`:

- Non CPI: reads the `router` account's current payload directly.
- CPI: calls the `router`'s read function.

See [sdk/single_val/Integration.md](sdk/single_val/Integration.md) for docs on SDK usage.

The SDK is [MIT](sdk/single_val/LICENSE), so a program that reads a Chronicle
`uScribe` oracle carries no licence obligation from it. The programs in this repo
are [BUSL 1.1](LICENSE).

## Build

The repository pins Rust, Agave, `cargo-build-sbf`, platform-tools, and Anchor in
`verify/manifest.toml`. Install those exact versions or otherwise xtask fails.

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
no mainnet. It uses an ephemeral wallet and an available RPC port.

To additionally exercise Squads multisig creation by cloning its program and
config from mainnet:

```bash
cargo xtask e2e --with-squads
```

There is also an optional integration test against the API providing ECDSA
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
