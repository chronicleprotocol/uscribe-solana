# uscribe-solana

- toll system
- standard interface, i.e. last poke time


A Solana (Anchor) port of uscribe. Because Solana has no
contract inheritance (EVM's `Consumer is UScribe, Toll`), the stack is split into
composable programs joined by CPI (cross program invocation):

| Program | Role | EVM analogue |
|---|---|---|
| `verifier` | Owns the **single global config** (`auth`, `toll`, validators, `bar`) **and is the poke entrypoint**: verifies, emits the `proofURI`, and pokes the named consumer | `UScribe` verification + base |
| `val-consumer` | Receives the verified poke from the verifier via `poke`; checks caller==verifier + wat==expected; stores `(val, age)`; serves reads gated by the global whitelist | `Consumer is UScribe, Toll` |
| `kisser` | Lets its own self-managing auth set grant (`kiss`) global read access | `KissGovernanceOperator` / `Kisser` |
| `uscribe-val-router` | Stable read endpoint: one `Route` PDA per feed points at the active consumer `(program, store)`; a governance `set_target` migrates every client atomically | `ChronicleRegistry` / proxy |
| `consumer-interface` (crate) | Chronicle-message helpers + the `poke` CPI ABI the verifier drives consumers with | shared consumer glue |
| `chronicle-std` (crate) | The `Membership` PDA primitive, one mechanism for both `Auth` and `Toll` | `chronicle-std` |

## Flow

The verifier is the poke entrypoint. It validates the signatures, emits the
proof URI, then "pokes" the named consumer with the verified data, signed as its
own config PDA, which is the consumer's proof the data is genuine.

```text
factory ── init_factory() ──▶ val-consumer   (binds the verifier once, passed as accounts — no hardcoded id)
factory ── create(name) ──▶ val-consumer   (mints a child for wat=keccak(name), stamped with the verifier; many per wat allowed)

validators ──sign (payload, proofURI) for wat off-chain──┐   payload = abi.encode(PokeData{uint48 age, uint128 val})
                                                               ▼
anyone ── poke(consumer, wat, payload, proofURI, sigs) ──▶ verifier
                                          ├─ verify sigs vs global validator set
                                          ├─ emit UPoked { wat, proofURI }          (the uri link)
                                          └─CPI poke(wat, payload, proofURI)──▶ val-consumer   (signed as config PDA)
                                                 checks caller==verifier PDA + wat==expected;
                                                 stores (val, age) into the created instance

consumer-of-oracle ── readWithAge ──▶ router ──CPI readWithAge──▶ val-consumer   (route follows the active store; the consumer checks the global toll; errs if never poked)

kisser authed ── kiss(reader) ──▶ kisser ──CPI kiss──▶ verifier   (global Toll; kisser PDA is authed on the verifier; add-only)
governance ── lift/drop/set_bar, kiss/diss ──▶ verifier ;  the kisser's authed list self-manages via rely/deny ──▶ kisser
```

## Layout

```
uscribe-solana/
├── crates/
│   ├── chronicle-std/           # Membership PDA primitive (auth + toll), off-chain enumeration
│   └── consumer-interface/      # Chronicle-message helpers + poke CPI ABI
└── programs/
    ├── verifier/                # global config + poke entrypoint (verify, emit uri, poke consumer)
    ├── consumers/
    │   └── val/                 # consumer: poke (from verifier) → store (val, age); readWithAge
    │       └── router/          # stable read endpoint: route per wat → active (program, store)
    └── operators/
        └── kisser/              # self-managing auth set; kiss (add-only whitelisting)
```

## Design notes

- **One global config.** All shared state; governance (`auth`), the reader
  whitelist (`toll`), the validator set, and `bar`, lives in a single account,
  the verifier's `VerifierConfig` (PDA `["verifier"]`). Only the verifier mutates
  it; consumers and operators load it read-only.
- **Verifier is the poke entrypoint.** `verifier::poke(consumer, wat,
  payload, proofURI, sigs)` reconstructs the Chronicle Signed Message, checks it
  against the global validator set (ids = `address[0]`, 256 slots, 256-bit bloom
  for uniqueness; `secp256k1_recover` is the `ecrecover` analogue), **emits the
  `proofURI`**, then CPIs `poke` on the named consumer. `verify(digest, sigs)`
  is still exposed as a standalone yes/no check for external callers.
- **Consumer trusts the verifier, not the caller.** The verifier signs the
  `poke` CPI **as its global config PDA**; the child's `poke` requires that
  signer to equal the **`verifier` address the factory stamped on the child**,
  its proof the data was verified ("the caller is the verifier"). It also checks
  the **wat is as expected**; the child's stored `wat` must match the poked wat.
- **No hardcoded program ids.** Beyond each program's own mandatory `declare_id!`,
  nothing is baked in at compile time. The `val-consumer` and `kisser` are **bound
  to a verifier at construction**: `init_factory` / `initialize` take the verifier
  *program* (constrained `executable`) and its *config PDA* (constrained
  `owner = that program`, which is what proves the pair belong together) as
  **accounts**, and record both keys. Every downstream constraint then reads them
  from state — the toll check uses `seeds::program = store.verifier_program`, and
  the kisser's CPI is pinned by `address = config.verifier_program` (Anchor's CPI
  targets `ctx.program.key()`, so that constraint is what fixes the callee). The
  `val-consumer` therefore doesn't depend on the verifier crate at all, and both
  are reusable against any verifier deployment.
- **Factory of children.** One `val-consumer` program is deployed once. The
  `Factory` PDA (`init_factory`, one-time) binds the verifier; `create(name)` then
  mints a **child** — a PDA seeded by the factory counter (`["val", index]`), so it
  has a deterministic address and **many children can serve the same wat** (each
  takes the next index) — stamped with the factory's `verifier_program` /
  `verifier_config` and its `wat`. `Factory.count` +
  `Created { wat, name, verifier_program, verifier_config, child, index }` events
  make every child fetchable.
  **Provenance is free to verify:** only `create` ever mints a `ValStore`, so any
  account of that type owned by the program is factory-minted (Anchor's
  `Account<ValStore>` enforces owner + discriminator). To also pin *which* feed,
  re-derive `["val", index]` — `findProgramAddress` off-chain, or a `seeds` +
  `seeds::program` constraint on-chain. Every context taking a store (`poke`,
  the readers) self-validates it against its own stored `index`, so a non-canonical
  look-alike is rejected during account validation.
  `create` is gated on the factory's **own auth set** (`init_factory` seeds the
  first member; `rely`/`deny` init/close markers) — distinct from the global
  `auth`, so the party that runs feeds can differ from Chronicle governance.
- **Gated bootstraps.** `verifier::initialize` and `val::init_factory` require the
  signer to be the **program upgrade authority** (checked via `ProgramData`), so
  the one-time global config / factory can't be front-run at deploy.
- **Consumer shares the verifier's upgrade authority.** `init_factory` also
  requires the `val-consumer` program's upgrade authority to **equal the verifier
  program's** (it reads both `ProgramData` accounts). Since children are PDAs of
  the one consumer program — not separate deployments — this is what "the
  factory's consumers share the verifier's upgrade authority" means in Solana
  terms. It's a **bootstrap-time** invariant: the loader still lets either
  authority be changed later, so keep both pointed at the same Squads vault.
- **Auth & toll are PDA-per-member sets.** `chronicle_std::Membership` is the
  Solana analogue of Solidity's `mapping(address => uint)`: a member is a marker
  PDA at `[AUTHED_SEED, who]` / `[TOLLED_SEED, who]` owned by the managing program
  — its *existence* is the membership. Unbounded, O(1), and rent is paid only per
  live member (no capped array). A privileged instruction is guarded declaratively
  by taking the caller's `[AUTHED_SEED, caller]` marker as an account; add/remove
  is `init`/`close` of the marker (`rely`/`deny`, `kiss`/`diss`). Both `auth` and
  `toll` use the identical mechanism, in every program.
- **Inherited global toll.** There's one reader whitelist — the verifier's toll
  set. A consumer's `readWithAge` inherits it by requiring the reader's
  `[TOLLED_SEED, reader]` marker **owned by the verifier program**
  (`seeds::program = store.verifier_program`); if the reader isn't tolled that
  PDA doesn't exist and the read can't be called. Kissed once, readable on every
  consumer. The consumer exposes `wat`/`name` metadata (public) plus the
  toll-gated `readWithAge`, which errors (`NoValue`) if the feed was never
  poked. Like uScribe, `wat = keccak256(name)`.
- **Enumeration is off-chain.** Listing every member (Solidity's `authed()` /
  `tolled()` `address[]` views) is a naive `getProgramAccounts` scan filtered by
  the `Membership` discriminator and its `set` byte — never done on-chain.
- **Age-monotonic replay protection.** The payload is opaque to the verifier;
  for the val consumer it is uScribe's `abi.encode(PokeData { uint48 age,
  uint128 val })`. `age` is therefore validator-signed (a relayer can't forge
  it), and the consumer requires it to strictly increase. The 18-decimal
  `uint128 val` is stored as-is.
- **Signature compatibility.** The verifier reconstructs the Chronicle Signed
  Message byte-for-byte (`"\x19Chronicle Signed Message:\n32"` prefix over
  `scheme ‖ wat ‖ payload ‖ proofURI`), matching uScribe's generic
  payload verification.
- **Stable reads via the router.** Clients hardcode only the router's id and a
  wat; `create` mints the child and — when the optional router accounts are
  supplied — CPIs the router's `init_route` in the same call, so a feed is born
  routed (omit them for an unrouted feed; `init_route` can still be called
  directly later). `Route { wat, name, program, store }`
  points at the active consumer; a data-model migration deploys the new consumer
  alongside the old and a single auth-gated `set_target` flips every client
  atomically. The router adds no gating of its own — the forwarded reader signer
  keeps the consumer's toll in force. Route creation is gated on the *target
  program's* auth set (a feed-deployment concern); retargeting on the router's
  own auth set (a governance concern).
- **Whitelisting via the kisser.** The `kisser` delegates *adding* readers to
  its own flat, **self-managing auth set** (members `rely`/`deny` each other).
  The kisser config PDA is `rely`'d as authed on the verifier, and its
  `kiss(reader)` CPIs `verifier::kiss` (init the reader's toll marker) signed as
  that PDA — the only thing its code can do. Whitelisting is **add-only**;
  revoking a reader (`diss`) stays with verifier governance, so a rogue kisser
  member can't un-whitelist.

## Governance

Authority is delegated to a dedicated governance program (the Solana analogue of
"Timelock + Gnosis Safe"): a **Squads v4 multisig** with its built-in
`time_lock`, whose **vault PDA** is the sole authed member of the global config's
`auth`. The program **upgrade authority** of every program must point at that
same vault — on Solana whoever can upgrade a program bypasses `Auth`.

```bash
solana program set-upgrade-authority <PROGRAM_ID> \
  --new-upgrade-authority <SQUADS_VAULT_PDA>
```

## Build

Requires the Solana toolchain (`cargo-build-sbf`, from the Anza CLI) and Anchor
0.31. Build each program **in isolation**:

```bash
./build.sh          # cargo build-sbf per program → target/deploy/*.so
```

> **Do not use a plain whole-workspace `anchor build` here.** `val-consumer` and
> `kisser` depend on `verifier` with `features = ["cpi"]` (which enables
> `no-entrypoint`), and Cargo feature unification then strips the verifier's own
> entrypoint in a workspace build — yielding a ~900-byte, non-deployable
> `verifier.so`. Building each program from its own directory keeps its
> entrypoint. `build.sh` does this; confirmed `.so` sizes are ~327K/316K/284K.
> It also builds **SBPF v3** (`--arch v3`): `cargo build-sbf` still defaults to
> `v0`, which a current Agave validator refuses to deploy ("Detected sbpf_version
> required by the executable which are not enabled").

Host-only typecheck (no Solana toolchain needed):

```bash
cargo check --workspace
```

## Test (localnet, end-to-end)

One command builds everything, boots a fresh validator, deploys all three
programs under a **Squads v4 multisig with a timelock**, and exercises the whole
system — poke, read, and a governed program upgrade:

```bash
./scripts/localnet.sh
```

It needs internet **once** (it clones the Squads v4 program from mainnet onto the
local validator, so governance is the real thing, not a stand-in). What it does:

1. `anchor keys sync` + builds each program's IDL and `.so` (memory-capped).
2. Boots `solana-test-validator` with Squads v4 cloned.
3. Deploys `verifier`, `val_consumer`, `kisser` (deployer is upgrade authority).
4. Creates a **2-of-3 Squads multisig, `time_lock = 5s`**, and bootstraps the
   programs with its **vault PDA** as the verifier's sole `auth` member.
5. Hands the **upgrade authority of all three programs** to that vault.
6. **Governance actions** (propose → 2 approvals → wait out timelock → execute):
   `lift` a validator, and `rely` the kisser so it may CPI `kiss`.
7. Mints a feed (`create("ETH/USD")`), then **pokes** it with a real Chronicle
   Signed Message signed by the lifted validator, and asserts the stored `(val, age)`.
8. Whitelists a reader through the **kisser** and reads through the inherited toll.
9. **Upgrades `val_consumer` through the timelocked multisig** (write-buffer →
   buffer authority to the vault → BPF-loader `Upgrade` as a vault transaction),
   asserting the program's ProgramData redeploy slot advanced.

Knobs (threshold, member count, timelock, `bar`, feed name, price) are at the top
of [scripts/e2e.ts](scripts/e2e.ts). The TS mirror of the Chronicle Signed Message
and the EVM-style validator addressing lives in
[scripts/lib/chronicle.ts](scripts/lib/chronicle.ts) and is kept byte-identical to
[crates/consumer-interface](crates/consumer-interface/src/lib.rs).

## Compute & transaction-size notes

- Each `secp256k1_recover` costs ~25k CU. For larger `bar`, raise the limit with
  `ComputeBudgetProgram::set_compute_unit_limit`.
- The `poke` transaction carries the payload plus `bar` × 65-byte signatures,
  against the 1232-byte cap; if `bar` is large, accumulate signatures across
  multiple transactions into a scratch PDA before a final `poke`.
- The `poke` CPI interface fixes account slot 0 (verifier config PDA signer) and
  slot 1 (the per-wat store); a consumer may require further accounts, which
  `poke` forwards as `remaining_accounts`. The `val-consumer` needs none (its
  store is provisioned ahead of time by the factory), so a poke passes just the
  store.
- A consumer's readers return via CPI return data (1024-byte cap); the example's
  `ValueAge` payload is tiny. Off-chain
  readers can just read the store account directly.
