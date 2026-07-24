# uscribe-solana

A Solana (Anchor) port of uScribe. Solana has no contract inheritance (EVM's
`Consumer is UScribe`), so the stack is small composable programs joined by
CPI:

| Program | Role | EVM analogue |
|---|---|---|
| `verifier` | The **poke entrypoint** and single global config (owner, validator set, `bar`): verifies signatures, emits the `proofURI`, CPIs the named consumer | `UScribe` |
| `val-consumer` | Feed factory + example consumer: stores a `(val, age)` per feed, serves public reads | `Consumer is UScribe` |
| `uscribe-val-router` | Route factory: `Route` PDAs point at the active consumer `(program, store)`; retargeting migrates every client atomically | `ChronicleRegistry` / proxy |
| `consumer-interface` (crate) | Chronicle-message digest + the `poke` CPI ABI | shared consumer glue |
| `sdk/val-reader` (crate) | Anchor-free reading SDK for integrators | `IReader` |

## Flow

```text
deployer ── init_factory ──▶ val-consumer     (binds the verifier once, passed as accounts — no hardcoded ids)
owner ──── create(name, wat) ──▶ val-consumer (mints a feed at ["val", wat, index]; wat = keccak256(name))

validators ──sign (payload, proofURI) for wat off-chain──┐   payload = abi.encode(PokeData{uint48 age, uint128 val})
                                                         ▼
anyone ── poke(consumer, wat, payload, proofURI, sigs) ──▶ verifier
                                  ├─ verify sigs vs global validator set (bar required)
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
├── docs/
│   └── Deployment.md            # copy-paste deployment runbook
└── programs/
    ├── verifier/                # global config + poke entrypoint
    └── consumers/
        └── val/                 # feed factory + (val, age) consumer
            └── router/          # route factory: (wat, index) → active (program, store)
```

## How it works

- **The verifier is the trust root.** Its single `VerifierConfig` PDA
  (`["verifier"]`) holds the owner, the validator registry (256 slots indexed
  by `addr[0]`), and `bar`. `poke` reconstructs the Chronicle Signed Message
  **byte-identically to EVM uScribe** (`"\x19Chronicle Signed Message:\n32"`
  over `scheme ‖ wat ‖ payload ‖ proofURI`, `secp256k1_recover` for
  `ecrecover`), then CPIs the consumer's `poke` **signed as the config PDA** —
  that signature is the consumer's proof the data was verified.
- **Consumers are factory-minted children.** `init_factory` binds a verifier
  (passed as accounts, recorded in state — no compile-time program ids);
  `create(name, wat)` mints a `ValStore` PDA at `["val", wat, index]` stamped
  with that verifier. The counter allows many feeds per wat, and `Created`
  events + the counter make all feeds enumerable. A store account of the right
  type is provenance in itself: only `create` mints them.
- **Pokes are replay-proof per feed.** The payload is opaque to the verifier;
  the val consumer decodes uScribe's `abi.encode(PokeData { uint48 age,
  uint128 val })`, requires `age` to strictly increase (age is inside the
  signed payload, so relayers can't forge it), and stores the 18-decimal
  `uint128 val` as-is.
- **Routes make reads migration-proof.** The router mirrors the consumer
  factory (`init_factory`, owner-gated `create`, counter-seeded PDAs at
  `["route", wat, index]`) but the two programs never call each other. A
  `Route` points at the active `(program, store)`; a data-model migration
  deploys the new consumer, mints its feeds, and one `set_target` flips every
  client atomically.
- **Roles are split on purpose.** Each program has a single `owner` in its
  config (with `set_owner`), deliberately separate from the program **upgrade
  authority** — day-to-day rights vs code-deployment rights. Two further
  roles: the factory's **offboarder** can `offboard`/`onboard` a feed (zeroes
  `(val, age)`, blocks pokes), and the router's **retargeter** is the only key
  that may flip a live route — minting is deployment, retargeting moves every
  reader, so it belongs to the timelock. Bootstraps (`initialize`,
  `init_factory`) require the upgrade authority, so they can't be front-run.

## Reading a feed

Three ways, all public:

1. **Zero-CPI (recommended on-chain)** — pass the route and store accounts,
   parse both in-process via `sdk/val-reader`'s `read_feed_direct(route,
   store, &wat)`. Anchor-free, all offsets hardcoded, layout drift caught by
   the crate's tests. This is the pattern Chainlink v2 and Pyth integrators
   use.
2. **CPI** — `read_feed_cpi(...)`, or call the router's `read_with_age`
   directly; it forwards to the routed consumer's getter and re-emits the
   `ValueAge` return data. Errors `NoValue` if never poked.
3. **Off-chain** — fetch and parse the accounts (`scripts/lib/read.ts`), or
   `.simulate()` the getters.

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
   layout `[verifier config PDA (signer), store, extras…]` — the verifier
   forwards any extra accounts verbatim. The payload encoding is entirely the
   consumer's concern (a struct, several values, a batch…); the verifier only
   proves the validators signed those bytes for that wat.
2. **Enforce the trust checks.** Require the poke's signer to equal the
   verifier config **stamped on the store at creation**, check the wat, and
   enforce a replay rule fitting the data model (the val consumer: strictly
   increasing `age`).
3. **Follow the factory pattern.** Counter-seeded store PDAs minted by an
   owner-gated `create`, verifier bound once at `init_factory` (gated on the
   upgrade authority), `Created` events for enumeration. Offboarding is
   optional but cheap to mirror.
4. **Serve reads both ways.** Getters via CPI return data, and a **documented
   fixed-offset prefix** so direct readers never depend on the full layout. A
   val/age-style consumer should reuse the existing prefix and
   `read_with_age` ABI — then existing routes can retarget to it and
   `sdk/val-reader` works unchanged. A genuinely different data model defines
   its own prefix + getter ABI and its own reading SDK; routes still work as
   pointers (they are data-model agnostic — only the router's `read_with_age`
   forwarder assumes `ValueAge`).

`crates/consumer-interface` (digest + CPI helper) and `sdk/val-reader`
(hardcoded offsets + layout-pinning tests against the program crates as
dev-dependencies) are the templates to copy.

## Governance

A **Squads v4 multisig** with its built-in `time_lock` is the Solana analogue
of "Safe + Timelock". Its **vault PDA** holds the governance roles (verifier
owner, offboarder, retargeter) **and the upgrade authority of every program**
— on Solana, whoever can upgrade a program bypasses any in-program owner, so
both must point at the same vault.

## Build

Requires the Solana toolchain (`cargo-build-sbf`, Anza) and Anchor 0.31:

```bash
./build.sh                 # per-program cargo build-sbf → target/deploy/*.so (SBPF v3)
cargo check --workspace    # host-only typecheck, no Solana toolchain needed
```

`build.sh` builds each program in isolation (bounds peak memory) and targets
SBPF v3 — plain `anchor build` emits v0 binaries that current validators
refuse to deploy.

## Test

```bash
./scripts/localnet.sh
```

Builds everything, boots a validator with the **real Squads v4 program**
cloned from mainnet (internet needed once), then exercises the whole system:
bootstrap, a governed `lift`, feed + route creation, a real signed poke,
direct/routed/zero-CPI reads, offboard/onboard, and a program upgrade through
the timelocked multisig. Knobs (threshold, timelock, `bar`, feed, price) sit
at the top of [scripts/e2e.ts](scripts/e2e.ts).

## Deploy

See [docs/Deployment.md](docs/Deployment.md) — copy-paste runbook from program
keypairs to a governed devnet/mainnet deployment, plus day-2 operations
(routes, ownership, upgrades).

## Compute & transaction-size notes

- Each `secp256k1_recover` costs ~25k CU — raise the limit via
  `ComputeBudgetProgram::set_compute_unit_limit` for larger `bar`.
- A poke carries `bar` × 65-byte signatures against the 1232-byte transaction
  cap; very large bars need signature accumulation across transactions.
- The poke CPI fixes account slots 0–1 (verifier config signer, store);
  consumer-specific extras are forwarded as `remaining_accounts`.
- Getter return data is capped at 1024 bytes; `ValueAge` is tiny, and direct
  reads bypass the cap entirely.
