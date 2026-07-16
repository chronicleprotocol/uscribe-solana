//! # chronicle-std (Solana)
//!
//! The reusable access-control primitive, mirroring Chronicle's EVM
//! `chronicle-std` but built the Solana way. Both `Auth` and `Toll` are the same
//! mechanism — a [`Membership`] marker PDA per member (existence == membership),
//! the analogue of Solidity's `mapping(address => uint)`:
//!
//! - **auth** — members at `[AUTHED_SEED, who]`, gate privileged instructions.
//! - **toll** — members at `[TOLLED_SEED, who]`, gate reads (and are checked
//!   cross-program: a consumer "inherits" the verifier's toll by validating the
//!   `[TOLLED_SEED, reader]` PDA under the verifier program).
//!
//! The set is unbounded and lookups are O(1). Listing every member is an
//! off-chain `getProgramAccounts` scan — never done on-chain.

pub mod instructions;
pub mod membership;

// `membership!`, `auth_accounts!` and `toll_accounts!` are exported at the crate
// root by `#[macro_export]`.
pub use membership::{
    AuthGranted, AuthRenounced, TollGranted, TollRenounced, AUTHED, AUTHED_SEED, TOLLED,
    TOLLED_SEED,
};
