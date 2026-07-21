//! # chronicle-std (Solana)
//!
//! The reusable access-control primitive, mirroring Chronicle's EVM
//! `chronicle-std` `Auth`. A member is a [`Membership`] marker PDA at
//! `[AUTHED_SEED, who]` owned by the managing program — its **existence** is
//! the membership, the analogue of Solidity's `mapping(address => uint)`.
//! Privileged instructions are gated by taking the caller's marker as an
//! account.
//!
//! The set is unbounded and lookups are O(1). Enumerating members is an
//! off-chain `getProgramAccounts` scan — never done on-chain.

pub mod instructions;
pub mod membership;

// `membership!` and `auth_accounts!` are exported at the crate root by
// `#[macro_export]`.
pub use membership::{AuthGranted, AuthRenounced, AUTHED_SEED};
