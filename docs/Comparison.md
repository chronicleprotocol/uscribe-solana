# Comparison: uScribe vs Chainlink and Pyth on Solana

A sanity-check of this design against the incumbent Solana oracles; how they write, how they are read and how protocols integrate with them.

## Architecture

| | uScribe (this repo) | Chainlink Data Feeds | Pyth (pull) | Chainlink Data Streams |
|---|---|---|---|---|
| Update model | anyone relays a validator-signed message; the verifier checks sigs on-chain, CPIs the consumer | push: OCR2 DON writes feed accounts on deviation/heartbeat | pull: anyone posts a Wormhole-signed update, receiver program verifies | pull: fetch signed report off-chain, `verify` CPI on-chain |
| Trust verified on-chain? | yes — `secp256k1_recover` vs the validator registry, `bar` threshold | yes — OCR2 `transmit` verifies exactly f+1 DON sigs on-chain; the store below trusts the aggregator PDA | yes — Wormhole guardian signatures | yes — DON signatures, `> f` threshold |
| Feed identity | router PDA `["router", index]`, stable across data-model migrations | feed account address (no proxy layer on Solana) | 32-byte feed id, `PriceUpdateV2` account chosen by the consumer | 32-byte feed id inside the report |
| Value type | `val u128`, 18-decimal fixed | `answer i128` × `10^decimals` (`decimals u8`, typically 8) | `price i64` + `exponent i32` + confidence `conf u64` | 18-decimal int values (`benchmark_price`, `bid`, `ask`) |
| Timestamp | `age u64` unix s, validator-signed, strictly increasing | `timestamp u32` unix s + `slot u64` | `publish_time i64` | `valid_from_timestamp` / `expires_at` |
| Staleness enforcement | reader's policy | reader's policy | SDK helper `get_price_no_older_than(clock, max_age, feed_id)` | expiry inside the signed report |
| Read gating / fees | none — reads public | none (funding is sponsorship/[SCALE](https://data.chain.link/)) | none on read; posting updates costs a fee | credentialed API (subscription); optional on-chain verify whitelist |
| Provenance | `proofURI` stored per value, part of the signed message | — | — | report blob is self-contained |

Architecturally the closest Chainlink relative to uScribe is **Data Streams**
(signed reports verified on-chain), not the push feeds — and notably that is
the flavor production money picked on Solana (see Kamino below). Push feeds do
verify f+1 DON signatures on-chain too (in OCR2 `transmit`), but only an
allowlisted transmitter may submit, and the report hash is SHA-256 (not
EVM-compatible); ours is permissionless relay with an EVM-identical keccak
digest.

## Consumer interface

| | uScribe | Chainlink v2 | Pyth |
|---|---|---|---|
| Read style | zero-CPI direct parse (or CPI getter) | zero-CPI direct parse (v1 was CPI, since abandoned) | zero-CPI: Anchor-deserialize `PriceUpdateV2` |
| Accounts per read | 2 (router + store) | 1 (feed) | 1 (price update) |
| SDK call | [`read(router, store, &wat)`](../sdk/val-reader/src/lib.rs) | [`v2::read_feed_v2(data, owner)`](https://github.com/smartcontractkit/chainlink-solana/blob/develop/sdk/chainlink-solana/src/lib.rs) → `.latest_round_data()` | [`get_price_no_older_than(...)`](https://github.com/pyth-network/pyth-crosschain/blob/main/target_chains/solana/pyth_solana_receiver_sdk/src/price_update.rs) |
| Layout contract | val/age prefix (`wat ++ val u128 ++ age u64`), survives migrations | full `Transmissions` layout (crate-private, "don't parse yourself") | full `PriceUpdateV2` layout via SDK |
| Return | `ValueAge { val: u128, age: u64 }` | `Round { round_id: u32, slot: u64, timestamp: u32, answer: i128 }` | `Price { price: i64, conf: u64, exponent: i32, publish_time: i64 }` |
| History | latest only | ring buffer, `round_data(round_id)` | latest posted update per account |

The ecosystem convention is **zero-CPI direct account reads** — Chainlink
moved off its CPI interface for exactly this reason (compute cost, account
plumbing), and Pyth never had one. Our `read` matches the
convention; the extra router account is the price of migration-proof identity,
which neither incumbent offers on Solana.

Sources: [Chainlink Solana data feeds docs](https://docs.chain.link/data-feeds/solana/using-data-feeds-solana)
· [store program](https://github.com/smartcontractkit/chainlink-solana/blob/develop/contracts/programs/store/src/lib.rs)
· [Data Streams on-chain verification](https://docs.chain.link/data-streams/tutorials/solana-onchain-report-verification)
· [chainlink-data-streams-solana verifier](https://github.com/smartcontractkit/chainlink-data-streams-solana)
· [Pyth receiver SDK](https://github.com/pyth-network/pyth-crosschain/tree/main/target_chains/solana/pyth_solana_receiver_sdk)

## How real protocols consume oracles

The files where production Solana protocols actually read prices — the shape a
uScribe integration has to fit:

- **Kamino Lend** — [programs/klend/src/utils/prices/mod.rs](https://github.com/Kamino-Finance/klend/blob/master/programs/klend/src/utils/prices/mod.rs)
  (+ [checks.rs](https://github.com/Kamino-Finance/klend/blob/master/programs/klend/src/utils/prices/checks.rs)):
  `get_price()` picks the most recent among Pyth/Switchboard/Scope per-token
  config; validation is theirs — max 2% confidence width, `max_age_price_seconds`
  staleness, TWAP-divergence tolerance.
- **Kamino Scope** (their oracle aggregator) — [programs/scope/src/oracles/](https://github.com/Kamino-Finance/scope/tree/master/programs/scope/src/oracles):
  ~30 per-provider adapter modules. [chainlink.rs](https://github.com/Kamino-Finance/scope/blob/master/programs/scope/src/oracles/chainlink.rs)
  is the only production Chainlink consumption we found on Solana — and it's
  **Data Streams verified reports** (60s staleness, confidence checks), not
  the push-feed read.
- **Drift** — [programs/drift/src/state/oracle.rs](https://github.com/drift-labs/protocol-v2/blob/master/programs/drift/src/state/oracle.rs):
  `OracleSource` enum with 13+ variants (Pyth push/pull/Lazer, Switchboard…),
  one dispatch normalizing every source — the canonical multi-provider
  adapter.
- **MarginFi v2** — [programs/marginfi/src/state/price.rs](https://github.com/mrgnlabs/marginfi-v2/blob/main/programs/marginfi/src/state/price.rs):
  `OraclePriceFeedAdapter` dispatching on per-bank `OracleSetup` config, with
  per-bank `max_age` threaded through every load.
- **Solend** — [token-lending/oracles/src/pyth.rs](https://github.com/solendprotocol/solana-program-library/blob/mainnet/token-lending/oracles/src/pyth.rs)
  (`mainnet` branch): 240-slot staleness bound, rejects >10% confidence width;
  dual pyth+switchboard pubkeys per reserve.
- **Official minimal examples** — Pyth's [send_usd](https://github.com/pyth-network/pyth-examples/blob/main/price_feeds/solana/send_usd/program/src/lib.rs)
  and Chainlink's [starter kit](https://github.com/smartcontractkit/solana-starter-kit/blob/main/programs/chainlink_solana_demo/src/lib.rs)
  — the single-provider patterns integrators copy.

The consistent shape: **nobody calls an oracle from business logic.** Every
protocol has an adapter module with a per-market config selecting the
provider, normalizes to an internal `(price, timestamp[, confidence])`, and
enforces its *own* staleness/sanity policy. Switching or adding a provider is
a governance write to that config plus a new enum arm.

## What this validates (and implies) for our design

1. **Zero-CPI direct reads are the right call.** Both incumbents converged on
   it; our val/age prefix + `read` matches, and the
   prefix-not-layout contract means we survive migrations where their parsers
   would break.
2. **Reader-side staleness is standard.** Every protocol above enforces its
   own `max_age`; exposing a clean validator-signed `age` is exactly what
   their checks consume. No need for enforcement on our side.
3. **The integration target is one enum arm — which requires one account.**
   A uScribe integration lands as `OracleSource::Chronicle` in a
   Drift/MarginFi/klend-style adapter: `read`, then feed the returned `age`
   into their existing staleness check. A worked example PR against one of
   these adapters is the most persuasive adoption artifact we could produce.

   The account count is what decides whether it *is* one enum arm. The
   adapters above budget accounts per position, against a ~35-account
   transaction cap (64 with lookup tables):

   - **MarginFi** enumerates a per-setup count — `Fixed: 1 (bank only)`,
     `ASSET_TAG_DEFAULT/SOL: 2 (bank + oracle)`,
     `ASSET_TAG_KAMINO/DRIFT/…: 3 (bank + oracle + reserve)` — over up to 16
     positions (`MAX_LENDING_ACCOUNT_BALANCES`).
   - **Mango v4** takes `n_banks` banks then `n_banks` oracles in strict
     order, count-validated; its `FixedOrderAccountRetriever` has no room for
     a third parallel array.
   - **Drift** is the hard case: `OracleMap::load` dispatches on account
     *owner* and stops consuming at the first unrecognized one — **one
     account per oracle**, structurally. A `(router, store)` pair is two
     accounts with two different owners; it does not fit the abstraction at
     all, only a loader change would.
   - **Kamino klend** reads through **Scope**, which collapses hundreds of
     prices into a single account — the market's answer to this pressure was
     N accounts → 1, not 1 → 2.

   This is why routers **mirror** their consumer's `(val, age)`: a read takes
   the router alone. One account per feed is Chainlink/Pyth parity, lands in
   marginfi's 2-account tier rather than its 3-account tier, and fits Drift
   unchanged. The mirror costs the *poker* ~10k CU per poke (~3% of a bar-13
   poke) and 142 transaction bytes, batched into the finalize transaction.
4. **Verify-on-chain is where the market went.** Kamino chose Chainlink's
   signed-report flow over its push feeds; Pyth is signature-verified by
   construction. Our poke path (validator signatures re-verified on-chain,
   provenance stored) is that same architecture — the push-feed "trust the
   writer key" model is the outlier now.
5. **What we lack vs incumbents:** confidence intervals (Pyth `conf`, used by
   every lender above for sanity checks), historical rounds (Chainlink ring
   buffer), and per-feed decimals metadata getters. None block integration —
   but a confidence field is the one integrators' existing checks expect and
   we cannot synthesize; worth a deliberate decision before the data model
   freezes.
