//! # Chronicle uScribe single_val SDK
//!
//! SDK to read a Chronicle uScribe single_val oracle from a router account.
//! No CPI, no other account, and no dependency beyond the account, error and
//! pubkey crates.
//!
//! ## Licence
//!
//! MIT. The programs this crate reads are under the Business Source
//! License 1.1.
//!
//! ---
//!
//! Chronicle Labs, Inc. · Security contact: <security@chroniclelabs.org>

#![deny(missing_docs)]

#[cfg(doctest)]
mod readme {
    #![doc = include_str!("../README.md")]
}

use std::fmt;

use solana_account_info::AccountInfo;
use solana_program_error::ProgramError;
use solana_pubkey::{pubkey, Pubkey};

/// The router program.
pub const ROUTER_PROGRAM_ID: Pubkey = pubkey!("4rwYTjb2pjZdGYrsHseCXhBLGHr7MyPRxi6pgyqefkqi");

/// Every Anchor account starts with an 8-byte discriminator.
const DISCRIMINATOR_LEN: usize = 8;

/// Anchor discriminator of the `Router` account:
/// `sha256("account:Router")[..8]`.
const ROUTER_DISCRIMINATOR: [u8; DISCRIMINATOR_LEN] = [94, 226, 217, 169, 186, 4, 198, 7];

// The uScribe single_val ABI.
const VAL_OFFSET: usize = 40;
const AGE_OFFSET: usize = 56;
const POKE_AGE_OFFSET: usize = 64;
const POKE_SLOT_OFFSET: usize = 72;
const PREFIX_END: usize = 80;

/// The decimal precision of uScribe values.
pub const DECIMALS: u8 = 18;

/// A uScribe single_val's latest data.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UScribeSingleValueData {
    /// The value, in [`DECIMALS`] precision.
    pub val: u128,
    /// The timestamp at which Chronicle Protocol signed the value.
    pub age: u64,
    /// The chain's timestamp at which the value landed onchain.
    pub poke_age: u64,
    /// The slot at which the value landed onchain.
    pub poke_slot: u64,
}

/// Why a read failed. As a [`ProgramError`] each one is `7000 + n`, in the
/// order below.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReadError {
    /// The router program does not own the account.
    InvalidOwner,
    /// The account is not a router.
    InvalidRouter,
    /// The router exists but holds no value.
    NoValue,
    /// The account data is already borrowed.
    AccountBorrowFailed,
}

/// Where [`ReadError`] starts as a [`ProgramError`]. It sits above Anchor's
/// user error base of 6000 to give integrators enough space.
const ERROR_CODE_OFFSET: u32 = 7000;

impl From<ReadError> for ProgramError {
    fn from(e: ReadError) -> Self {
        ProgramError::Custom(ERROR_CODE_OFFSET + e as u32)
    }
}

impl fmt::Display for ReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            ReadError::InvalidOwner => "wrong owner",
            ReadError::InvalidRouter => "not a router",
            ReadError::NoValue => "no value",
            ReadError::AccountBorrowFailed => "already borrowed",
        })
    }
}

impl std::error::Error for ReadError {}

/// Reads a router's latest data. No CPI is necessary.
pub fn read(router: &AccountInfo) -> Result<UScribeSingleValueData, ReadError> {
    if router.owner != &ROUTER_PROGRAM_ID {
        return Err(ReadError::InvalidOwner);
    }

    let data = router
        .try_borrow_data()
        .map_err(|_| ReadError::AccountBorrowFailed)?;

    let single_val = parse_router_data(&data)?;
    if single_val.age == 0 {
        return Err(ReadError::NoValue);
    }

    Ok(single_val)
}

/// Parses the [`UScribeSingleValueData`] from given router bytes.
fn parse_router_data(data: &[u8]) -> Result<UScribeSingleValueData, ReadError> {
    if data.len() < PREFIX_END || data[..DISCRIMINATOR_LEN] != ROUTER_DISCRIMINATOR {
        return Err(ReadError::InvalidRouter);
    }

    let val = u128::from_le_bytes(data[VAL_OFFSET..AGE_OFFSET].try_into().unwrap());
    let age = u64::from_le_bytes(data[AGE_OFFSET..POKE_AGE_OFFSET].try_into().unwrap());
    let poke_age = u64::from_le_bytes(data[POKE_AGE_OFFSET..POKE_SLOT_OFFSET].try_into().unwrap());
    let poke_slot = u64::from_le_bytes(data[POKE_SLOT_OFFSET..PREFIX_END].try_into().unwrap());

    Ok(UScribeSingleValueData {
        val,
        age,
        poke_age,
        poke_slot,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use anchor_lang::{AnchorSerialize, Discriminator};
    use proptest::prelude::*;

    //--------------------------------------------------------------------------
    // Fixtures

    fn account_bytes<T: AnchorSerialize>(disc: &[u8], value: &T) -> Vec<u8> {
        let mut data = disc.to_vec();
        value.serialize(&mut data).unwrap();
        data
    }

    fn router_bytes(wat: [u8; 32], val: u128, age: u64, poke_age: u64, poke_slot: u64) -> Vec<u8> {
        let router = uscribe_single_val_router::Router {
            wat,
            val,
            age,
            poke_age,
            poke_slot,
            consumer_program: Pubkey::new_unique(),
            consumer: Pubkey::new_unique(),
            creator: Pubkey::new_unique(),
            nonce: 7,
            bump: 254,
            decimals: DECIMALS,
            name: "ETH/USD".into(),
        };
        account_bytes(&ROUTER_DISCRIMINATOR, &router)
    }

    fn consumer_bytes(
        wat: [u8; 32],
        val: u128,
        age: u64,
        poke_age: u64,
        poke_slot: u64,
    ) -> Vec<u8> {
        let consumer = uscribe_single_val_consumer::Consumer {
            wat,
            val,
            age,
            poke_age,
            poke_slot,
            verifier_program: Pubkey::new_unique(),
            verifier_config: Pubkey::new_unique(),
            router_program: uscribe_single_val_router::ID,
            router: Pubkey::new_unique(),
            creator: Pubkey::new_unique(),
            nonce: 7,
            bump: 254,
            decimals: DECIMALS,
            name: "ETH/USD".into(),
            proof_uri: "ipfs://p".into(),
        };
        account_bytes(
            uscribe_single_val_consumer::Consumer::DISCRIMINATOR,
            &consumer,
        )
    }

    /// Runs `f` over an `AccountInfo` holding `data` and owned by `owner`.
    ///
    /// An `AccountInfo` borrows both the lamports and the data, so it cannot
    /// outlive the call that makes it. Hence the closure.
    fn with_account<R>(data: &mut [u8], owner: &Pubkey, f: impl FnOnce(&AccountInfo) -> R) -> R {
        let key = Pubkey::new_unique();
        let mut lamports = 1u64;
        let info = AccountInfo::new(&key, false, false, &mut lamports, data, owner, false);
        f(&info)
    }

    //--------------------------------------------------------------------------
    // Pins

    #[test]
    fn pinned_constants() {
        assert_eq!(ROUTER_PROGRAM_ID, uscribe_single_val_router::ID);
        assert_eq!(
            ROUTER_DISCRIMINATOR,
            uscribe_single_val_router::Router::DISCRIMINATOR
        );
        assert_eq!(DECIMALS, uscribe_single_val_router::Router::DECIMALS);
    }

    #[test]
    fn error_codes() {
        for (err, code) in [
            (ReadError::InvalidOwner, 7000),
            (ReadError::InvalidRouter, 7001),
            (ReadError::NoValue, 7002),
            (ReadError::AccountBorrowFailed, 7003),
        ] {
            assert_eq!(ProgramError::from(err), ProgramError::Custom(code));
        }
    }

    // TODO: An invariant between the two programs, not one of the SDK. Move it
    // to the LiteSVM suite in the test refactor.
    #[test]
    fn pull_discriminator_matches() {
        assert_eq!(
            uscribe_single_val_router::instruction::Pull::DISCRIMINATOR,
            uscribe_single_val_consumer::PULL_DISCRIMINATOR
        );
    }

    //--------------------------------------------------------------------------
    // read

    #[test]
    fn read_fails_if_data_is_already_borrowed() {
        let mut data = router_bytes([1u8; 32], 1, 1, 1, 1);
        with_account(&mut data, &ROUTER_PROGRAM_ID, |info| {
            let _held = info.try_borrow_mut_data().unwrap();
            assert_eq!(read(info), Err(ReadError::AccountBorrowFailed));
        });
    }

    //--------------------------------------------------------------------------
    // Properties

    proptest! {
        #[test]
        fn prop_read_returns_correct_data(
            wat: [u8; 32], val: u128, age in 1u64..=u64::MAX, poke_age: u64, poke_slot: u64,
        ) {
            let mut data = router_bytes(wat, val, age, poke_age, poke_slot);
            prop_assert_eq!(
                with_account(&mut data, &ROUTER_PROGRAM_ID, read).unwrap(),
                UScribeSingleValueData { val, age, poke_age, poke_slot }
            );
        }

        #[test]
        fn prop_read_fails_if_another_program_owns_account(owner: [u8; 32]) {
            let owner = Pubkey::new_from_array(owner);
            prop_assume!(owner != ROUTER_PROGRAM_ID);

            let mut data = router_bytes([1u8; 32], 1, 1, 1, 1);
            prop_assert_eq!(
                with_account(&mut data, &owner, read),
                Err(ReadError::InvalidOwner)
            );
        }

        #[test]
        fn prop_read_fails_if_discriminator_does_not_match(disc: [u8; 8]) {
            prop_assume!(disc != ROUTER_DISCRIMINATOR);

            let mut data = router_bytes([1u8; 32], 1, 1, 1, 1);
            data[..DISCRIMINATOR_LEN].copy_from_slice(&disc);
            prop_assert_eq!(
                with_account(&mut data, &ROUTER_PROGRAM_ID, read),
                Err(ReadError::InvalidRouter)
            );
        }

        #[test]
        fn prop_read_fails_if_account_is_shorter_than_prefix(len in 0usize..PREFIX_END) {
            let mut data = router_bytes([1u8; 32], 1, 1, 1, 1);
            data.truncate(len);
            prop_assert_eq!(
                with_account(&mut data, &ROUTER_PROGRAM_ID, read),
                Err(ReadError::InvalidRouter)
            );
        }

        #[test]
        fn prop_read_fails_if_age_is_zero(
            wat: [u8; 32], val: u128, poke_age: u64, poke_slot: u64,
        ) {
            let mut data = router_bytes(wat, val, 0, poke_age, poke_slot);
            prop_assert_eq!(
                with_account(&mut data, &ROUTER_PROGRAM_ID, read),
                Err(ReadError::NoValue)
            );
        }

        #[test]
        fn prop_read_fails_if_given_consumer_account(
            wat: [u8; 32], val: u128, age in 1u64..=u64::MAX, poke_age: u64, poke_slot: u64,
        ) {
            let mut data = consumer_bytes(wat, val, age, poke_age, poke_slot);
            prop_assert_eq!(
                with_account(&mut data, &ROUTER_PROGRAM_ID, read),
                Err(ReadError::InvalidRouter)
            );
        }

        #[test]
        fn prop_read_never_panics(
            mut data in prop::collection::vec(any::<u8>(), 0..200),
            owner: [u8; 32],
            ours: bool,
        ) {
            let owner = if ours {
                ROUTER_PROGRAM_ID
            } else {
                Pubkey::new_from_array(owner)
            };
            let _ = with_account(&mut data, &owner, read);
        }

        #[test]
        fn prop_router_and_consumer_share_prefix(
            wat: [u8; 32], val: u128, age: u64, poke_age: u64, poke_slot: u64,
        ) {
            let router = router_bytes(wat, val, age, poke_age, poke_slot);
            let consumer = consumer_bytes(wat, val, age, poke_age, poke_slot);
            // The discriminator differs by account type, the prefix must not.
            prop_assert_eq!(
                &router[DISCRIMINATOR_LEN..PREFIX_END],
                &consumer[DISCRIMINATOR_LEN..PREFIX_END]
            );
        }
    }
}
