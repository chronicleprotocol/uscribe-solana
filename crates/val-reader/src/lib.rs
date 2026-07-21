//! # uScribe val/age reader
//!
//! The zero-CPI read path for routed val/age feeds.
//!
//! Every val/age-style store starts with the same prefix right after its
//! 8-byte discriminator — `wat [u8; 32] ++ val u128 ++ age u64`, Borsh
//! little-endian — whatever else a consumer's data model appends. Readers
//! parse these fixed offsets, so a data-model migration (a governance
//! `set_target` on the route) never breaks them.
//!
//! Embed [`ChronicleFeed`] in an `Accounts` struct and call `.read()` in the
//! handler; the constraints pin route → store, no CPI anywhere:
//!
//! ```ignore
//! #[derive(Accounts)]
//! pub struct UsePrice<'info> {
//!     pub feed: ChronicleFeed<'info>,
//! }
//!
//! let ValueAge { val, age } = ctx.accounts.feed.read()?;
//! ```

use anchor_lang::prelude::*;

pub use uscribe_val_router::Route;

/// Offsets of the val/age prefix (after the 8-byte discriminator).
pub const WAT_OFFSET: usize = 8;
pub const VAL_OFFSET: usize = 40;
pub const AGE_OFFSET: usize = 56;
/// Minimum length of a conforming store account.
pub const PREFIX_END: usize = 64;

/// A feed's latest `(val, age)` — byte-compatible with the val consumer's
/// `readWithAge` return data.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct ValueAge {
    pub val: u128,
    pub age: u64,
}

/// Parses the val/age prefix out of raw store-account data; errors while the
/// feed has no value.
pub fn read_val_age(data: &[u8]) -> Result<ValueAge> {
    require!(data.len() >= PREFIX_END, ReadError::NotValAgeStore);
    let val = u128::from_le_bytes(data[VAL_OFFSET..AGE_OFFSET].try_into().unwrap());
    let age = u64::from_le_bytes(data[AGE_OFFSET..PREFIX_END].try_into().unwrap());
    require!(age != 0, ReadError::NoValue);
    Ok(ValueAge { val, age })
}

/// The store's own wat. After a consumer migration it may differ from the
/// route's wat (the route's is the stable client-facing identity).
pub fn read_wat(data: &[u8]) -> Result<[u8; 32]> {
    require!(data.len() >= PREFIX_END, ReadError::NotValAgeStore);
    Ok(data[WAT_OFFSET..VAL_OFFSET].try_into().unwrap())
}

/// The stable route PDA for `wat`.
pub fn route_address(wat: &[u8; 32]) -> Pubkey {
    Pubkey::find_program_address(&[Route::SEED, wat], &uscribe_val_router::ID).0
}

/// A routed feed, ready to embed in a consumer's `Accounts` struct: pass the
/// feed's route PDA plus whatever store it currently targets, and `.read()`.
/// The constraints pin the route to its canonical PDA and the store to the
/// routed `(program, store)`, so a governance retarget fails stale
/// transactions closed instead of serving the old feed.
#[derive(Accounts)]
pub struct ChronicleFeed<'info> {
    #[account(
        seeds = [Route::SEED, route.wat.as_ref()],
        bump = route.bump,
        seeds::program = uscribe_val_router::ID,
    )]
    pub route: Account<'info, Route>,
    /// CHECK: pinned by `address` + `owner` to the routed `(program, store)`;
    /// contents are parsed via the val/age prefix.
    #[account(address = route.store, owner = route.program)]
    pub store: UncheckedAccount<'info>,
}

impl ChronicleFeed<'_> {
    /// The latest `(val, age)`; errors while the feed has no value.
    pub fn read(&self) -> Result<ValueAge> {
        read_val_age(&self.store.try_borrow_data()?)
    }

    /// The routed store's own wat.
    pub fn wat(&self) -> Result<[u8; 32]> {
        read_wat(&self.store.try_borrow_data()?)
    }
}

#[error_code]
pub enum ReadError {
    #[msg("Account is too small to be a val/age store")]
    NotValAgeStore,
    #[msg("Feed has no value yet")]
    NoValue,
}
