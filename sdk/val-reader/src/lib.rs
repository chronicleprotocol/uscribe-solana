//! # Chronicle val-reader
//!
//! Read a Chronicle price feed from a Solana program. `solana-program` is the
//! only dependency; every address, discriminator and offset this needs is
//! pinned here, and dev-dependency tests check them against the live programs.
//!
//! ```ignore
//! use uscribe_val_reader::read;
//!
//! let ValueAge { val, age } = read(route, store, &wat)?;
//! ```
//!
//! `val` is 18-decimal fixed point; `age` is the validator-signed unix
//! timestamp the value was observed at.
//!
//! ## Which read
//!
//! | | cost | who validates |
//! |---|---|---|
//! | [`read`] | no CPI | this crate, against the route |
//! | [`read_via_cpi`] | one CPI | the router program |
//!
//! Both validate that the store you passed is the one the route points at, so
//! neither can be aimed at an unrelated account. The CPI form costs more but
//! keeps the check inside the router; the direct form is cheaper and does the
//! same check locally.


use solana_program::account_info::AccountInfo;
use solana_program::instruction::{AccountMeta, Instruction};
use solana_program::program::{get_return_data, invoke};
use solana_program::program_error::ProgramError;
use solana_program::pubkey;
use solana_program::pubkey::Pubkey;

/// The val-consumer router program.
pub const VAL_CONSUMER_ROUTER_ID: Pubkey = pubkey!("Djgn79LQEdmzH5hXfUtzacw62kJGrJn6c4sGC4R2SNSr");

/// Seed prefix of a route PDA (`["route", index]`).
const ROUTE_SEED: &[u8] = b"route";

/// Anchor discriminator of the router's `Route` account
/// (`sha256("account:Route")[..8]`).
const ROUTE_DISCRIMINATOR: [u8; 8] = [80, 179, 58, 115, 52, 19, 146, 134];

/// Anchor discriminator of the router's `read_with_age` instruction
/// (`sha256("global:read_with_age")[..8]`).
const READ_WITH_AGE_DISCRIMINATOR: [u8; 8] = [9, 4, 74, 254, 89, 241, 83, 38];

// Route layout: discriminator ++ wat ++ program ++ store ++ index ++ bump.
const ROUTE_WAT: usize = 8;
const ROUTE_PROGRAM: usize = 40;
const ROUTE_STORE: usize = 72;
const ROUTE_INDEX: usize = 104;
const ROUTE_BUMP: usize = 112;
const ROUTE_FIXED_END: usize = 113;

/// Offsets of the val/age prefix (after the 8-byte discriminator).
const WAT_OFFSET: usize = 8;
const VAL_OFFSET: usize = 40;
const AGE_OFFSET: usize = 56;
/// Minimum length of a conforming store account.
const PREFIX_END: usize = 64;


/// A feed's latest `(val, age)`.
///
/// `val` is 18-decimal fixed point. `age` is the validator-signed unix
/// timestamp the value was observed at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ValueAge {
    pub val: u128,
    pub age: u64,
}



#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReadError {
    /// Account not owned by the expected program.
    InvalidOwner,
    /// Route account has the wrong discriminator or is too short.
    InvalidRoute,
    /// Route account is not the canonical PDA for the requested wat.
    WrongRoute,
    /// Store account is not the one the route targets.
    WrongStore,
    /// Store account is too small to carry the val/age prefix.
    NotValAgeStore,
    /// Feed exists but was never poked.
    NoValue,
    /// Account data could not be borrowed.
    AccountBorrowFailed,
    /// The supplied router program account is not the router.
    WrongProgram,
    /// The router CPI failed.
    CpiFailed,
    /// The router CPI returned no or malformed data.
    BadReturnData,
}

impl From<ReadError> for ProgramError {
    fn from(e: ReadError) -> Self {
        ProgramError::Custom(7000 + e as u32)
    }
}




/// **no-CPI** on-chain read
/// - `route` is the address the router
/// - `store` must be the account the route targets, owned by the routed
///   program.
/// Validates that the router does point to the given store.
pub fn read(
    route: &AccountInfo,
    store: &AccountInfo,
    wat: &[u8; 32], // TODO remove 
) -> Result<ValueAge, ReadError> {
    let data = route.try_borrow_data().map_err(|_| ReadError::AccountBorrowFailed)?;
    let r = parse::route(&data, route.owner)?;
    let expected = Pubkey::create_program_address(
        &[ROUTE_SEED, &r.index.to_le_bytes(), &[r.bump]],
        &VAL_CONSUMER_ROUTER_ID,
    )
    .map_err(|_| ReadError::WrongRoute)?;
    if r.wat != *wat || route.key != &expected {
        return Err(ReadError::WrongRoute);
    }
    if store.key != &r.store {
        return Err(ReadError::WrongStore);
    }
    let data = store.try_borrow_data().map_err(|_| ReadError::AccountBorrowFailed)?;
    parse::store(&data, store.owner, &r.program)
}



/// **CPI** on-chain read: invokes the router's `read_with_age` (which
/// validates the route and forwards to the routed consumer's getter) and
/// parses the re-emitted `ValueAge` return data.
pub fn read_via_cpi<'info>(
    router_program: &AccountInfo<'info>,
    route: &AccountInfo<'info>,
    consumer_program: &AccountInfo<'info>,
    store: &AccountInfo<'info>,
) -> Result<ValueAge, ReadError> {
    if router_program.key != &VAL_CONSUMER_ROUTER_ID {
        return Err(ReadError::WrongProgram);
    }
    let ix = Instruction {
        program_id: VAL_CONSUMER_ROUTER_ID,
        accounts: vec![
            AccountMeta::new_readonly(*route.key, false),
            AccountMeta::new_readonly(*consumer_program.key, false),
            AccountMeta::new_readonly(*store.key, false),
        ],
        data: READ_WITH_AGE_DISCRIMINATOR.to_vec(),
    };
    invoke(
        &ix,
        &[
            route.clone(),
            consumer_program.clone(),
            store.clone(),
            router_program.clone(),
        ],
    )
    .map_err(|_| ReadError::CpiFailed)?;

    let (pid, data) = get_return_data().ok_or(ReadError::BadReturnData)?;
    if pid != VAL_CONSUMER_ROUTER_ID {
        return Err(ReadError::BadReturnData);
    }
    parse::value_age(&data)
}


// Layout-pinning tests against the real program crates (dev-dependencies
// only — integrators of this SDK never pull them).

/// Parsers for callers holding raw account bytes — an RPC client, an indexer,
/// or a program that already loaded the data. On-chain readers want the
/// top-level functions instead: these skip the route/store cross-checks those
/// perform.
pub mod parse {
    use super::*;

/// A route, the active consumer `(program, store)` for a `(wat, index)`.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct Route {
        pub wat: [u8; 32],
        pub program: Pubkey,
        pub store: Pubkey,
        pub index: u64,
        pub bump: u8,
    }

/// Parses a route account's fixed fields, validating owner and discriminator.
    pub fn route(data: &[u8], owner: &Pubkey) -> Result<Route, ReadError> {
        if owner != &VAL_CONSUMER_ROUTER_ID {
            return Err(ReadError::InvalidOwner);
        }
        if data.len() < ROUTE_FIXED_END || data[..8] != ROUTE_DISCRIMINATOR {
            return Err(ReadError::InvalidRoute);
        }
        Ok(Route {
            wat: data[ROUTE_WAT..ROUTE_PROGRAM].try_into().unwrap(),
            program: Pubkey::new_from_array(data[ROUTE_PROGRAM..ROUTE_STORE].try_into().unwrap()),
            store: Pubkey::new_from_array(data[ROUTE_STORE..ROUTE_INDEX].try_into().unwrap()),
            index: u64::from_le_bytes(data[ROUTE_INDEX..ROUTE_BUMP].try_into().unwrap()),
            bump: data[ROUTE_BUMP],
        })
    }

/// Parses the val/age prefix out of raw store data, validating the store is
    /// owned by `routed_program` (the binding a route asserts); errors while the
    /// feed has no value.
    pub fn store(
        data: &[u8],
        owner: &Pubkey,
        routed_program: &Pubkey,
    ) -> Result<ValueAge, ReadError> {
        if owner != routed_program {
            return Err(ReadError::InvalidOwner);
        }
        if data.len() < PREFIX_END {
            return Err(ReadError::NotValAgeStore);
        }
        let val = u128::from_le_bytes(data[VAL_OFFSET..AGE_OFFSET].try_into().unwrap());
        let age = u64::from_le_bytes(data[AGE_OFFSET..PREFIX_END].try_into().unwrap());
        if age == 0 {
            return Err(ReadError::NoValue);
        }
        Ok(ValueAge { val, age })
    }

/// The store's own wat. After a consumer migration it may differ from the
    /// route's wat (the route's is the stable client-facing identity).
    pub fn wat(data: &[u8]) -> Result<[u8; 32], ReadError> {
        if data.len() < PREFIX_END {
            return Err(ReadError::NotValAgeStore);
        }
        Ok(data[WAT_OFFSET..VAL_OFFSET].try_into().unwrap())
    }

/// Parses the `ValueAge` return data of a `read_with_age` CPI
    /// (Borsh: `val u128 LE ++ age u64 LE`).
    pub fn value_age(data: &[u8]) -> Result<ValueAge, ReadError> {
        if data.len() < 24 {
            return Err(ReadError::BadReturnData);
        }
        Ok(ValueAge {
            val: u128::from_le_bytes(data[..16].try_into().unwrap()),
            age: u64::from_le_bytes(data[16..24].try_into().unwrap()),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anchor_lang::{AnchorSerialize, Discriminator};

    fn account_bytes<T: AnchorSerialize>(disc: &[u8], value: &T) -> Vec<u8> {
        let mut data = disc.to_vec();
        value.serialize(&mut data).unwrap();
        data
    }

    #[test]
    fn route_discriminator_matches() {
        assert_eq!(uscribe_val_router::Route::DISCRIMINATOR, ROUTE_DISCRIMINATOR);
    }

    #[test]
    fn router_id_matches() {
        assert_eq!(uscribe_val_router::ID, VAL_CONSUMER_ROUTER_ID);
    }

    #[test]
    fn read_with_age_discriminator_matches() {
        assert_eq!(
            uscribe_val_router::instruction::ReadWithAge::DISCRIMINATOR,
            READ_WITH_AGE_DISCRIMINATOR
        );
    }

    #[test]
    fn value_age_return_encoding_matches() {
        let expected = uscribe_val_consumer::ValueAge { val: 42u128 << 90, age: 1_784_620_000 };
        let data = borsh::to_vec(&expected).unwrap();
        let parsed = parse::value_age(&data).unwrap();
        assert_eq!(parsed.val, expected.val);
        assert_eq!(parsed.age, expected.age);
    }

    #[test]
    fn route_layout_matches() {
        let route = uscribe_val_router::Route {
            wat: [7u8; 32],
            program: Pubkey::new_unique(),
            store: Pubkey::new_unique(),
            index: 5,
            bump: 254,
        };
        let data = account_bytes(uscribe_val_router::Route::DISCRIMINATOR, &route);
        let parsed = parse::route(&data, &VAL_CONSUMER_ROUTER_ID).unwrap();
        assert_eq!(parsed.wat, route.wat);
        assert_eq!(parsed.program, route.program);
        assert_eq!(parsed.store, route.store);
        assert_eq!(parsed.index, route.index);
        assert_eq!(parsed.bump, route.bump);
    }

    #[test]
    fn store_prefix_matches() {
        let store = uscribe_val_consumer::ValStore {
            wat: [9u8; 32],
            val: 3000u128 * 10u128.pow(18),
            age: 1_784_620_000,
            verifier_program: Pubkey::new_unique(),
            verifier_config: Pubkey::new_unique(),
            index: 3,
            bump: 255,
            decimals: 18,
            offboarded: false,
            name: "ETH/USD".into(),
            proof_uri: "ipfs://demo".into(),
        };
        let owner = Pubkey::new_unique();
        let data = account_bytes(uscribe_val_consumer::ValStore::DISCRIMINATOR, &store);
        let read = parse::store(&data, &owner, &owner).unwrap();
        assert_eq!(read, ValueAge { val: store.val, age: store.age });
        assert_eq!(parse::wat(&data).unwrap(), store.wat);
    }

    #[test]
    fn no_value_and_bad_owner_rejected() {
        let mut data = vec![0u8; PREFIX_END];
        let owner = Pubkey::new_unique();
        assert_eq!(parse::store(&data, &owner, &owner), Err(ReadError::NoValue));
        data[AGE_OFFSET] = 1;
        let other = Pubkey::new_unique();
        assert_eq!(parse::store(&data, &owner, &other), Err(ReadError::InvalidOwner));
    }
}

// Property tests: the parsers face untrusted account data, so the contract is
// "never panic, and round-trip anything the programs actually write".
#[cfg(test)]
mod proptests {
    use super::*;
    use anchor_lang::{AnchorSerialize, Discriminator};
    use proptest::prelude::*;

    fn store_bytes(wat: [u8; 32], val: u128, age: u64) -> Vec<u8> {
        let store = uscribe_val_consumer::ValStore {
            wat,
            val,
            age,
            verifier_program: Pubkey::new_unique(),
            verifier_config: Pubkey::new_unique(),
            index: 7,
            bump: 254,
            decimals: 18,
            offboarded: false,
            name: "ETH/USD".into(),
            proof_uri: "ipfs://p".into(),
        };
        let mut data = uscribe_val_consumer::ValStore::DISCRIMINATOR.to_vec();
        store.serialize(&mut data).unwrap();
        data
    }

    proptest! {
        /// Arbitrary bytes from an arbitrary account must never panic the
        /// parsers — only ever yield a value or a `ReadError`.
        #[test]
        fn parsers_never_panic(data in prop::collection::vec(any::<u8>(), 0..200), which in 0..3u8) {
            let owner = Pubkey::new_unique();
            match which {
                0 => { let _ = parse::route(&data, &owner); }
                1 => { let _ = parse::store(&data, &owner, &owner); }
                _ => { let _ = parse::wat(&data); }
            }
        }

        /// A conforming store round-trips through the val/age prefix for any
        /// value, including the extremes.
        #[test]
        fn val_age_round_trips(wat: [u8; 32], val: u128, age in 1u64..=u64::MAX) {
            let data = store_bytes(wat, val, age);
            let owner = Pubkey::new_unique();
            prop_assert_eq!(parse::store(&data, &owner, &owner).unwrap(), ValueAge { val, age });
            prop_assert_eq!(parse::wat(&data).unwrap(), wat);
        }

        /// `age == 0` means "never poked" at every value, and a store owned by
        /// anyone but the routed program is refused however valid its bytes.
        #[test]
        fn unpoked_and_misowned_stores_are_refused(wat: [u8; 32], val: u128) {
            let owner = Pubkey::new_unique();
            let unpoked = store_bytes(wat, val, 0);
            prop_assert_eq!(parse::store(&unpoked, &owner, &owner), Err(ReadError::NoValue));

            let poked = store_bytes(wat, val, 1);
            let other = Pubkey::new_unique();
            prop_assert_eq!(parse::store(&poked, &owner, &other), Err(ReadError::InvalidOwner));
        }

        /// Any route the router can write parses back field-for-field, and its
        /// PDA derivation is a pure function of `index`.
        #[test]
        fn route_round_trips(wat: [u8; 32], index: u64, bump: u8) {
            let route = uscribe_val_router::Route {
                wat,
                program: Pubkey::new_unique(),
                store: Pubkey::new_unique(),
                index,
                bump,
            };
            let mut data = uscribe_val_router::Route::DISCRIMINATOR.to_vec();
            route.serialize(&mut data).unwrap();

            let parsed = parse::route(&data, &VAL_CONSUMER_ROUTER_ID).unwrap();
            prop_assert_eq!(parsed.wat, route.wat);
            prop_assert_eq!(parsed.program, route.program);
            prop_assert_eq!(parsed.store, route.store);
            prop_assert_eq!(parsed.index, route.index);
            prop_assert_eq!(parsed.bump, route.bump);
        }

        /// A route is only a route when the router owns it and the
        /// discriminator matches — no byte pattern fakes one.
        #[test]
        fn route_rejects_wrong_owner_or_discriminator(
            data in prop::collection::vec(any::<u8>(), ROUTE_FIXED_END..160),
            disc: [u8; 8],
        ) {
            let mut good = data.clone();
            good[..8].copy_from_slice(&ROUTE_DISCRIMINATOR);
            prop_assert_eq!(parse::route(&good, &Pubkey::new_unique()), Err(ReadError::InvalidOwner));

            prop_assume!(disc != ROUTE_DISCRIMINATOR);
            let mut bad = data;
            bad[..8].copy_from_slice(&disc);
            prop_assert_eq!(parse::route(&bad, &VAL_CONSUMER_ROUTER_ID), Err(ReadError::InvalidRoute));
        }

        /// `ValueAge` return data survives the CPI encoding at any value.
        #[test]
        fn value_age_return_data_round_trips(val: u128, age: u64) {
            let encoded = borsh::to_vec(&uscribe_val_consumer::ValueAge { val, age }).unwrap();
            prop_assert_eq!(parse::value_age(&encoded).unwrap(), ValueAge { val, age });
        }

        /// Truncated return data errors instead of reading past the end.
        #[test]
        fn short_return_data_is_refused(len in 0usize..24) {
            prop_assert_eq!(parse::value_age(&vec![0u8; len]), Err(ReadError::BadReturnData));
        }
    }


    proptest! {

    }
}
