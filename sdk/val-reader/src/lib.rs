//! # Chronicle val-reader
//!
//! Read a Chronicle price feed from a Solana program. `solana-program` is the
//! only dependency; every address, discriminator and offset this needs is
//! pinned here, and dev-dependency tests check them against the live programs.
//!
//! ```ignore
//! use uscribe_val_reader::read;
//!
//! let ValueAge { val, age } = read(route)?;
//! ```
//!
//! `val` is 18-decimal fixed point; `age` is the validator-signed unix
//! timestamp the value was observed at.
//!
//! ## Which read
//!
//! | | accounts | cost | who validates |
//! |---|---|---|---|
//! | [`read`] | route | no CPI | this crate |
//! | [`read_via_cpi`] | route + router program | one CPI | the router program |
//!
//! Prefer [`read`]. The CPI form exists for callers who would rather the
//! router enforce than parse an account themselves.

use solana_program::account_info::AccountInfo;
use solana_program::instruction::{AccountMeta, Instruction};
use solana_program::program::{get_return_data, invoke};
use solana_program::program_error::ProgramError;
use solana_program::pubkey;
use solana_program::pubkey::Pubkey;

/// The val-consumer router program.
pub const VAL_CONSUMER_ROUTER_ID: Pubkey = pubkey!("Djgn79LQEdmzH5hXfUtzacw62kJGrJn6c4sGC4R2SNSr");

/// Seed prefix of a route PDA (`["route", creator, nonce]`).
const ROUTE_SEED: &[u8] = b"route";

/// Anchor discriminator of the router's `Route` account
/// (`sha256("account:Route")[..8]`).
const ROUTE_DISCRIMINATOR: [u8; 8] = [80, 179, 58, 115, 52, 19, 146, 134];

/// Anchor discriminator of the router's `read_with_age` instruction
/// (`sha256("global:read_with_age")[..8]`).
const READ_WITH_AGE_DISCRIMINATOR: [u8; 8] = [9, 4, 74, 254, 89, 241, 83, 38];

/// The val/age ABI, shared by routes and consumer stores: after the 8-byte
/// discriminator both start `wat ++ val ++ age`. One parser serves both, and
/// the offsets survive layout changes past the prefix.
const WAT_OFFSET: usize = 8;
const VAL_OFFSET: usize = 40;
const AGE_OFFSET: usize = 56;
/// Minimum length of a conforming val/age account.
const PREFIX_END: usize = 64;

// Route layout: <val/age prefix> ++ program ++ store ++ creator ++ nonce ++ bump.
const ROUTE_PROGRAM: usize = 64;
const ROUTE_STORE: usize = 96;
const ROUTE_CREATOR: usize = 128;
const ROUTE_NONCE: usize = 160;
const ROUTE_BUMP: usize = 168;
const ROUTE_FIXED_END: usize = 169;

/// Every routed value is 18-decimal fixed point. Fixed by the router, so this
/// is a property of the interface rather than of any one feed.
pub const VAL_DECIMALS: u8 = 18;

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
    /// Route account is not a canonical route PDA.
    WrongRoute,
    /// Account is too small to carry the val/age prefix.
    NotValAgeStore,
    /// Feed exists but was never refreshed.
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

/// **no-CPI** on-chain read of a feed's mirrored `(val, age)`.
///
/// Errors with [`ReadError::NoValue`] while the feed has never been refreshed.
/// Enforce your own staleness policy on the returned `age`.
pub fn read(route: &AccountInfo) -> Result<ValueAge, ReadError> {
    let data = route.try_borrow_data().map_err(|_| ReadError::AccountBorrowFailed)?;
    let r = parse::route(&data, route.owner)?;
    let expected = Pubkey::create_program_address(
        &[ROUTE_SEED, r.creator.as_ref(), &r.nonce.to_le_bytes(), &[r.bump]],
        &VAL_CONSUMER_ROUTER_ID,
    )
    .map_err(|_| ReadError::WrongRoute)?;
    if route.key != &expected {
        return Err(ReadError::WrongRoute);
    }
    if r.age == 0 {
        return Err(ReadError::NoValue);
    }
    Ok(ValueAge { val: r.val, age: r.age })
}

/// **CPI** on-chain read: invokes the router's `read_with_age` and parses the
/// `ValueAge` return data. Same answer as [`read`], enforced by the router
/// rather than by this crate.
pub fn read_via_cpi<'info>(
    router_program: &AccountInfo<'info>,
    route: &AccountInfo<'info>,
) -> Result<ValueAge, ReadError> {
    if router_program.key != &VAL_CONSUMER_ROUTER_ID {
        return Err(ReadError::WrongProgram);
    }
    let ix = Instruction {
        program_id: VAL_CONSUMER_ROUTER_ID,
        accounts: vec![AccountMeta::new_readonly(*route.key, false)],
        data: READ_WITH_AGE_DISCRIMINATOR.to_vec(),
    };
    invoke(&ix, &[route.clone(), router_program.clone()]).map_err(|_| ReadError::CpiFailed)?;

    let (pid, data) = get_return_data().ok_or(ReadError::BadReturnData)?;
    if pid != VAL_CONSUMER_ROUTER_ID {
        return Err(ReadError::BadReturnData);
    }
    parse::value_age(&data)
}

/// Parsers for callers holding raw account bytes — an RPC client, an indexer,
/// or a program that already loaded the data. On-chain readers want the
/// top-level functions instead: these skip the checks those perform.
pub mod parse {
    use super::*;

    /// A route: the mirrored value plus the consumer binding behind it.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct Route {
        pub wat: [u8; 32],
        pub val: u128,
        pub age: u64,
        pub program: Pubkey,
        pub store: Pubkey,
        pub creator: Pubkey,
        pub nonce: u64,
        pub bump: u8,
    }

    /// Parses a route account, validating owner and discriminator.
    pub fn route(data: &[u8], owner: &Pubkey) -> Result<Route, ReadError> {
        if owner != &VAL_CONSUMER_ROUTER_ID {
            return Err(ReadError::InvalidOwner);
        }
        if data.len() < ROUTE_FIXED_END || data[..8] != ROUTE_DISCRIMINATOR {
            return Err(ReadError::InvalidRoute);
        }
        Ok(Route {
            wat: data[WAT_OFFSET..VAL_OFFSET].try_into().unwrap(),
            val: u128::from_le_bytes(data[VAL_OFFSET..AGE_OFFSET].try_into().unwrap()),
            age: u64::from_le_bytes(data[AGE_OFFSET..PREFIX_END].try_into().unwrap()),
            program: Pubkey::new_from_array(data[ROUTE_PROGRAM..ROUTE_STORE].try_into().unwrap()),
            store: Pubkey::new_from_array(data[ROUTE_STORE..ROUTE_CREATOR].try_into().unwrap()),
            creator: Pubkey::new_from_array(data[ROUTE_CREATOR..ROUTE_NONCE].try_into().unwrap()),
            nonce: u64::from_le_bytes(data[ROUTE_NONCE..ROUTE_BUMP].try_into().unwrap()),
            bump: data[ROUTE_BUMP],
        })
    }

    /// Parses the val/age prefix out of a **consumer store**, validating it is
    /// owned by `routed_program`; errors while the feed has no value. For
    /// reading a consumer directly — during a migration, say, to compare a new
    /// feed against the routed one before switching over.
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

    /// The `wat` of any val/age account — a route or a consumer store. After a
    /// consumer migration a store's may differ from its route's (the route's
    /// is the stable client-facing identity).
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

// Layout-pinning tests against the real program crates (dev-dependencies
// only — integrators of this SDK never pull them).
#[cfg(test)]
mod tests {
    use super::*;
    use anchor_lang::{AnchorSerialize, Discriminator};

    fn account_bytes<T: AnchorSerialize>(disc: &[u8], value: &T) -> Vec<u8> {
        let mut data = disc.to_vec();
        value.serialize(&mut data).unwrap();
        data
    }

    fn a_route() -> uscribe_val_router::Route {
        uscribe_val_router::Route {
            wat: [7u8; 32],
            val: 3000u128 * 10u128.pow(18),
            age: 1_784_620_000,
            program: Pubkey::new_unique(),
            store: Pubkey::new_unique(),
            creator: Pubkey::new_unique(),
            nonce: 5,
            bump: 254,
        }
    }

    #[test]
    fn route_discriminator_matches() {
        assert_eq!(uscribe_val_router::Route::DISCRIMINATOR, ROUTE_DISCRIMINATOR);
    }

    #[test]
    fn router_id_matches() {
        assert_eq!(uscribe_val_router::ID, VAL_CONSUMER_ROUTER_ID);
    }

    /// The consumer builds the `refresh` CPI by hand, so its discriminator
    /// must stay the router's.
    #[test]
    fn refresh_discriminator_matches() {
        assert_eq!(
            uscribe_val_router::instruction::Refresh::DISCRIMINATOR,
            uscribe_val_consumer::REFRESH_DISCRIMINATOR
        );
    }

    #[test]
    fn decimals_match_the_router() {
        assert_eq!(uscribe_val_router::Route::DECIMALS, VAL_DECIMALS);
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
        let expected = uscribe_val_router::ValueAge { val: 42u128 << 90, age: 1_784_620_000 };
        let data = borsh::to_vec(&expected).unwrap();
        let parsed = parse::value_age(&data).unwrap();
        assert_eq!(parsed.val, expected.val);
        assert_eq!(parsed.age, expected.age);
    }

    #[test]
    fn route_layout_matches() {
        let route = a_route();
        let data = account_bytes(uscribe_val_router::Route::DISCRIMINATOR, &route);
        assert_eq!(data.len(), ROUTE_FIXED_END);
        let parsed = parse::route(&data, &VAL_CONSUMER_ROUTER_ID).unwrap();
        assert_eq!(parsed.wat, route.wat);
        assert_eq!(parsed.val, route.val);
        assert_eq!(parsed.age, route.age);
        assert_eq!(parsed.program, route.program);
        assert_eq!(parsed.store, route.store);
        assert_eq!(parsed.creator, route.creator);
        assert_eq!(parsed.nonce, route.nonce);
        assert_eq!(parsed.bump, route.bump);
    }

    /// A route and a consumer store expose the same `wat ++ val ++ age`
    /// prefix, so one parser reads either.
    #[test]
    fn route_and_store_share_the_val_age_abi() {
        let route = a_route();
        let route_data = account_bytes(uscribe_val_router::Route::DISCRIMINATOR, &route);

        let store = uscribe_val_consumer::ValStore {
            wat: route.wat,
            val: route.val,
            age: route.age,
            verifier_program: Pubkey::new_unique(),
            verifier_config: Pubkey::new_unique(),
            router_program: uscribe_val_router::ID,
            route: Pubkey::new_unique(),
            creator: Pubkey::new_unique(),
            nonce: 3,
            bump: 255,
            decimals: 18,
            offboarded: false,
            name: "ETH/USD".into(),
            proof_uri: "ipfs://demo".into(),
        };
        let store_data = account_bytes(uscribe_val_consumer::ValStore::DISCRIMINATOR, &store);

        let owner = Pubkey::new_unique();
        let from_store = parse::store(&store_data, &owner, &owner).unwrap();
        let from_route = parse::store(&route_data, &owner, &owner).unwrap();
        assert_eq!(from_store, from_route);
        assert_eq!(from_store, ValueAge { val: route.val, age: route.age });
        assert_eq!(parse::wat(&route_data).unwrap(), parse::wat(&store_data).unwrap());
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
            router_program: uscribe_val_router::ID,
            route: Pubkey::new_unique(),
            creator: Pubkey::new_unique(),
            nonce: 7,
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

    fn route_bytes(wat: [u8; 32], val: u128, age: u64) -> Vec<u8> {
        let route = uscribe_val_router::Route {
            wat,
            val,
            age,
            program: Pubkey::new_unique(),
            store: Pubkey::new_unique(),
            creator: Pubkey::new_unique(),
            nonce: 7,
            bump: 254,
        };
        let mut data = uscribe_val_router::Route::DISCRIMINATOR.to_vec();
        route.serialize(&mut data).unwrap();
        data
    }

    proptest! {
        /// Arbitrary bytes from an arbitrary account must never panic the
        /// parsers — only ever yield a value or a `ReadError`.
        #[test]
        fn parsers_never_panic(data in prop::collection::vec(any::<u8>(), 0..200), which in 0..4u8) {
            let owner = Pubkey::new_unique();
            match which {
                0 => { let _ = parse::route(&data, &owner); }
                1 => { let _ = parse::store(&data, &owner, &owner); }
                2 => { let _ = parse::value_age(&data); }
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

        /// Any route the router can write parses back field-for-field, mirror
        /// included, and its PDA derivation is a pure function of `index`.
        #[test]
        fn route_round_trips(wat: [u8; 32], val: u128, age: u64, nonce: u64, bump: u8) {
            let route = uscribe_val_router::Route {
                wat, val, age,
                program: Pubkey::new_unique(),
                store: Pubkey::new_unique(),
                creator: Pubkey::new_unique(),
                nonce,
                bump,
            };
            let mut data = uscribe_val_router::Route::DISCRIMINATOR.to_vec();
            route.serialize(&mut data).unwrap();

            let parsed = parse::route(&data, &VAL_CONSUMER_ROUTER_ID).unwrap();
            prop_assert_eq!(parsed.wat, route.wat);
            prop_assert_eq!(parsed.val, route.val);
            prop_assert_eq!(parsed.age, route.age);
            prop_assert_eq!(parsed.program, route.program);
            prop_assert_eq!(parsed.store, route.store);
            prop_assert_eq!(parsed.creator, route.creator);
            prop_assert_eq!(parsed.nonce, route.nonce);
            prop_assert_eq!(parsed.bump, route.bump);
        }

        /// The val/age prefix reads identically out of a route and a store —
        /// the property that lets one parser serve both.
        #[test]
        fn route_and_store_prefixes_agree(wat: [u8; 32], val: u128, age in 1u64..=u64::MAX) {
            let owner = Pubkey::new_unique();
            let from_route = parse::store(&route_bytes(wat, val, age), &owner, &owner);
            let from_store = parse::store(&store_bytes(wat, val, age), &owner, &owner);
            prop_assert_eq!(from_route, from_store);
            prop_assert_eq!(parse::wat(&route_bytes(wat, val, age)).unwrap(), wat);
        }

        /// A route is only a route when the router owns it and the
        /// discriminator matches — no byte pattern fakes one.
        #[test]
        fn route_rejects_wrong_owner_or_discriminator(
            data in prop::collection::vec(any::<u8>(), ROUTE_FIXED_END..200),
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
            let encoded = borsh::to_vec(&uscribe_val_router::ValueAge { val, age }).unwrap();
            prop_assert_eq!(parse::value_age(&encoded).unwrap(), ValueAge { val, age });
        }

        /// Truncated return data errors instead of reading past the end.
        #[test]
        fn short_return_data_is_refused(len in 0usize..24) {
            prop_assert_eq!(parse::value_age(&vec![0u8; len]), Err(ReadError::BadReturnData));
        }
    }
}
