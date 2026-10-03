# uScribe-solana

A Solana (Anchor) port of _ChronicleProtocol_'s [uScribe](https://github.com/chronicleprotocol/uscribe).

## Architecture

The `uScribe` oracle is built around a global [`verifier`](programs/verifier/src/lib.rs)
program that is responsible for validating all oracle updates.

This program maintains a global config PDA with a validator set stored in the
Ethereum address format and a `bar` value. All oracle updates, called `pokes`,
must be signed by `bar` validators from the config set.

The forward is a CPI signed by the verifier's *poke signer*, the PDA
`["poke", keccak(wat ++ keccak(payload) ++ keccak(proof_uri))]` over the poke
arguments. A consumer recomputes that digest from the arguments it receives and
requires that PDA as the signer. It needs no knowledge of how, and which,
validators signed.

The existing `(val, age)` `consumer` is also paired with a `router` which is the
contract that should be read by the client. The `router` has the `consumer` it
reads from set in config, with this value being updatable by an owner.
The `consumer` implementation also has its respective `router` stored and when
poked it will call `pull` on the router such that the `router` and `consumer`
are always in-sync. This mechanism allows for two consumers to be poked in
parallel, representing the current and upgraded data model for testing.

Once required the `router` can be pointed at the new `consumer` without any
changes required by those reading from the `router` as an oracle.
Since the `router` always stores the current (val,age) pair itself, a reader of
the oracle only needs to reference the `router` in a transaction that reads the
oracle and so requires no awareness of the current `consumer`.

### Consumers

The `consumer` programs receive verified payloads from the `verifier` to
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

The SDK reads the `router` account directly. It makes no CPI, and it needs no
account but the `router`.

See [sdk/single_val/Integration.md](sdk/single_val/Integration.md) for docs on SDK usage.

The SDK is [MIT](sdk/single_val/LICENSE), so a program that reads a Chronicle
`uScribe` oracle carries no licence obligation from it. The programs in this repo
are [BUSL 1.1](LICENSE).

## Build

The repository pins Rust, Agave, `cargo-build-sbf`, platform-tools, Anchor and
`solana-verify` in `manifest.toml`. Install those exact versions or otherwise
xtask fails.

```bash
cargo xtask build          # per-program cargo build-sbf → target/deploy/*.so (SBPF v3)
cargo check --workspace    # host-only typecheck, no Solana toolchain needed
```

`build` is for local work. `verify` builds through `solana-verify` in a pinned
container, so the bytes come out the same on every machine and the hash is
worth publishing. `deploy` uploads what `verify` built.

## Test

```bash
cargo xtask test           # program suite, LiteSVM + property tests (seconds)
cargo test --workspace     # host-only crates, SDK parsers and digest/ABI properties
```
