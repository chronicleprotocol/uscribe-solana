# uscribe-solana

- [_] Review The contracts and comments
  - [x] Verifier
  - [x] Consumer
  - [_] Router
- [x] Review the SDK
- [_] Review the tests
- [x] Review the consumer interface crate
- [_] Review the deployment scripts
- [_] Write a proper readme
- [_] Write a proper design doc
- [_] Clean up comparison doc

A Solana (Anchor) port of uScribe.

https://github.com/chronicleprotocol/uscribe

| Program | Role | EVM analogue |
|---|---|---|
| `verifier` | The **poke entrypoint** and single global config (owner, validator set, `bar`): verifies signatures, emits the `proofURI`, CPIs the named consumer | `UScribe` |
| `val-consumer` | Feed factory + (val,age) consumer: stores a `(val, age)` per wat, serves public reads | `Consumer is UScribe` |
| `uscribe-val-router` | Route factory: `Route` PDAs point at the active consumer `(program, store)`; retargeting migrates every client atomically | `UScribeRouter` |
| `consumer-interface` (crate) | Chronicle-message digest + the `poke` CPI ABI | |
| `sdk/val-reader` (crate) | Anchor-free reading SDK for integrators | `IReader` |

## Flow

```text
deployer ── init_factory ──▶ val-consumer     (binds the verifier once, passed as accounts — no hardcoded ids)
owner ──── create(name) ──▶ val-consumer       (mints a feed at ["val", index]; wat = keccak256(name))

validators ──sign (payload, proofURI) for wat off-chain──┐   payload = abi.encode(PokeData{uint48 age, uint128 val})
                                                         ▼
anyone ── open_poke_scratch(digest) ──▶ verifier      (one atomic tx for small bars;
       ── accumulate_poke_scratch(sigs) ──▶ verifier    each sig verified on arrival)
       ── finalize_poke_scratch(wat, payload, proofURI) ──▶ verifier
                                  ├─ require >= bar distinct verified signers
                                  ├─ emit UPoked { wat, proofURI }
                                  └─ CPI poke(wat, payload, proofURI) ──▶ val-consumer   (signed as config PDA)
                                        checks caller == stamped verifier, wat, age strictly increasing;
                                        stores (val, age, proofURI)

reader ── read_with_age ──▶ router ── CPI ──▶ val-consumer    (or zero-CPI: parse route + store directly)

owner ── lift / drop / set_bar / set_owner ──▶ verifier
```

## Layout

```
uscribe-solana/
├── crates/
│   └── consumer-interface/      # Chronicle-message helpers + poke CPI ABI
├── sdk/
│   └── val-reader/              # anchor-free reading SDK (direct + CPI reads)
├── crates/ops/                  # deployment, governance + e2e CLI (uscribe-ops)
├── docs/
│   ├── Deployment.md            # copy-paste deployment runbook
│   └── Comparison.md            # vs Chainlink/Pyth + real integrator links
└── programs/
    ├── verifier/                # global config + poke entrypoint
    └── consumers/
        └── val/                 # feed factory + (val, age) consumer
            └── router/          # route factory: route index → active (program, store)
```

## Internals

- **The verifier is the trust root.** Its single `VerifierConfig` PDA
  (`["verifier"]`) holds the owner, the validator registry (256 slots indexed
  by `addr[0]`), and `bar`. `poke` reconstructs the Chronicle Signed Message
  **byte-identically to EVM uScribe** (`"\x19Chronicle Signed Message:\n32"`
  over `scheme ‖ wat ‖ payload ‖ proofURI`, `secp256k1_recover` for
  `ecrecover`), then CPIs the consumer's `poke` **signed as the config PDA**.
- **Consumers are factory-minted children.** `init_factory` binds a verifier recorded in state.
  `create(name)` mints a `ValStore` PDA at `["val", index]` stamped
  with that verifier. The counter allows many feeds per wat, and `Created`
  events + the counter make all feeds enumerable. A store account of the right
  type is provenance in itself: only `create` mints them.
- **Pokes are replay-proof per feed.** The payload is opaque to the verifier;
  the val consumer decodes uScribe's `abi.encode(PokeData { uint48 age,
  uint128 val })`, requires `age` to strictly increase (age is inside the
  signed payload, so relayers can't forge it), and stores the 18-decimal
  `uint128 val` as-is.
- **Poking is a scratch flow, at any bar.** A transaction carries only ~12
  ECDSA signatures (65 bytes each against the 1232-byte cap), so signatures
  accumulate into a scratch account instead of riding one instruction:
  `open_poke_scratch(digest)` → `accumulate_poke_scratch(sigs)` batches (each
  signature verified on arrival, distinct signers tracked in a bitmap) →
  `finalize_poke_scratch(wat, payload, proofURI)`, which requires ≥ `bar`
  verified signers, pokes the consumer, and refunds the scratch rent to its
  opener (`close_poke_scratch` abandons one instead). **Solana instructions
  batch atomically**, so a small-bar poke is still a single transaction —
  open, accumulate and finalize as three instructions, the scratch created and
  closed within it; only large bars need extra transactions for the
  accumulate step. A scratch PDA is seeded by `(digest, opener)` and every
  mutation needs the opener's signature, so concurrent relayers never collide
  and nobody can squat or cancel another's accumulation. Scratches bind to a
  registry `epoch` bumped by every `lift`/`drop`, so validator-set changes
  strand in-flight accumulations. Tested to the maximum: all 256 registry
  slots signing at `bar = 255`.
- **Accumulated proofs are readable on their own.** `verify_poke_scratch` is a
  permissionless, read-only check that succeeds when a scratch holds ≥ `bar`
  verified signatures for its digest, returning that digest as return data —
  so any program can CPI it to ask "did enough validators sign *this* message?"
  without a poke. That's the pull-oracle primitive: a consumer computes the
  digest of the data it was handed, CPIs the check, and compares.
- **Routes make reads migration-proof.** The router mirrors the consumer
  factory (`init_factory`, owner-gated `create`, counter-seeded PDAs at
  `["route", index]`) but the two programs never call each other. A
  `Route` points at the active `(program, store)`; a data-model migration
  deploys the new consumer, mints its feeds, and one `set_target` flips every
  client atomically.

## Reading a feed

Three ways, all public:

1. **Zero-CPI (recommended on-chain)**: pass the route and store accounts,
   parse both in-process via `sdk/val-reader`'s `read_feed_direct(route,
   store, &wat)`.
2. **CPI**: call the router's `read_with_age` directly; it forwards to the 
   routed consumer's getter and re-emits the `ValueAge` return data. 
   Errors `NoValue` if never poked.
3. **Off-chain**: fetch and parse the accounts — `sdk/val-reader`'s
   `parse_route` + `read_val_age`, or `uscribe-ops read --route-index N`.

Every store opens with the **val/age prefix** — `wat [u8;32] ++ val u128 ++
age u64`, little-endian, right after the 8-byte discriminator — and `Route` is
fixed-size, so direct readers survive data-model migrations: the prefix, not
the full layout, is the contract. Staleness policy is the reader's: compare
`age` (validator-signed unix seconds) against the clock, like every Solana
oracle.

## Adding a new consumer type

The val consumer is one data model — a `(val, age)` pair. Any payload the
validators sign can back a consumer. A new consumer type must:

1. **Expose the poke ABI.** An instruction named `poke(wat, payload,
   proof_uri)` with `consumer_interface::POKE_DISCRIMINATOR` and account
   layout `[verifier config PDA (signer), store, extras…]`, the verifier
   forwards any extra accounts.
2. **Enforce the trust checks.** Require the poke's signer to equal the
   verifier config **stamped on the store at creation**, check the wat, and
   enforce a replay rule fitting the data model (the val consumer: strictly
   increasing `age`). **Pin your payload length.** The signed digest covers
   `scheme ‖ wat ‖ payload ‖ proofURI` with **no length delimiters** (as on the
   EVM), so a relayer can re-split bytes between `payload` and `proofURI` and
   the signatures still verify. The val consumer is safe because it demands
   exactly 64 bytes; a consumer taking variable-length payloads must
   disambiguate itself, or shifted proofURI bytes could change the value it
   reports.
3. **Follow the factory pattern.** Counter-seeded store PDAs minted by an
   owner-gated `create`, verifier bound once at `init_factory` (gated on the
   upgrade authority), `Created` events for enumeration. Offboarding is
   optional but cheap to mirror.
4. **Serve reads both ways.** Getters via CPI return data, and a **documented
   fixed-offset prefix** so direct readers never depend on the full layout. A
   val/age-style consumer should reuse the existing prefix and
   `read_with_age` ABI; then existing routes can retarget to it and
   `sdk/val-reader` works unchanged.

`crates/consumer-interface` (digest + CPI helper) and `sdk/val-reader`
(hardcoded offsets + layout-pinning tests against the program crates as
dev-dependencies) are the templates to copy.

## Governance

A **Squads v4 multisig** with its built-in `time_lock` is the Solana analogue
of "Safe + Timelock". Its **vault PDA** holds the governance roles (verifier
owner, offboarder, retargeter) **and the upgrade authority of every program**.

## Build

Requires the Solana toolchain (`cargo-build-sbf`, Anza) and Anchor 0.31:

```bash
./build.sh                 # per-program cargo build-sbf → target/deploy/*.so (SBPF v3)
cargo check --workspace    # host-only typecheck, no Solana toolchain needed
```

## Test

```bash
./scripts/test.sh          # program suite: LiteSVM + property tests (seconds)
cargo test --workspace     # host-only crates: SDK parsers, digest/ABI properties
./scripts/localnet.sh      # end-to-end on a real validator under Squads governance
```

The repo is **Rust end to end** — no Node toolchain. Deployment lives in
`crates/ops` (binary `uscribe-ops`) and covers exactly the bring-up steps:

```bash
ops deploy-multisig --members <K1>,<K2> --threshold 1 --time-lock 0
ops init-verifier --bar 13 --validators 0x…,0x…
ops init-consumer --offboarder <VAULT>
ops init-router   --retargeter <VAULT>
ops set-owner --program verifier --new-owner <VAULT>
ops status                       # what's deployed, who holds every role
```

Everything after deployment — creating feeds and routes, retargeting,
offboarding, rotating roles, upgrading programs — is a governance action
executed through [Squads](https://app.squads.so) against the vault, so it has
no code here. [docs/Deployment.md](docs/Deployment.md) is the runbook.

Instructions are built straight from the program crates, so an ABI change is a
compile error rather than a runtime surprise. `crates/ops/src/squads.rs` mirrors
one Squads instruction (multisig creation) because the official Rust SDK pins
Solana 1.x, which can't coexist with this workspace's 2.x stack.

## Deploy

See [docs/Deployment.md](docs/Deployment.md).
