//! # Chronicle single_val SDK
//!
//! Reads a Chronicle price from a router account. No CPI, no other account,
//! and no dependency beyond the account, error and pubkey crates.
//!
//! ```
//! use solana_account_info::AccountInfo;
//! use uscribe_single_val_sdk::{read, ReadError, ValueAge};
//!
//! /// The oracle applies no staleness limit. Each reader applies its own.
//! fn price_if_fresh(router: &AccountInfo, now: u64) -> Result<Option<u128>, ReadError> {
//!     let ValueAge { val, age } = read(router)?;
//!     Ok((now.saturating_sub(age) <= 3600).then_some(val))
//! }
//! ```
//!
//! `val` is 18-decimal fixed point. `age` is the unix time of the value. The
//! validators signed it.
//!
//! [`read`] parses the router account.
//!
//! ## Licence
//!
//! MIT. The programs this crate reads are under the Business Source
//! License 1.1.

#![deny(missing_docs)]

use std::fmt;

use solana_account_info::AccountInfo;
use solana_program_error::ProgramError;
use solana_pubkey::{pubkey, Pubkey};

/// The router program.
pub const ROUTER_PROGRAM_ID: Pubkey = pubkey!("4rwYTjb2pjZdGYrsHseCXhBLGHr7MyPRxi6pgyqefkqi");

/// Anchor discriminator of the `Router` account:
/// `sha256("account:Router")[..8]`.
const ROUTER_DISCRIMINATOR: [u8; 8] = [94, 226, 217, 169, 186, 4, 198, 7];

/// The single_val ABI: `wat ++ val ++ age` after the 8-byte discriminator,
/// in a router and a consumer alike.
const WAT_OFFSET: usize = 8;
const VAL_OFFSET: usize = 40;
const AGE_OFFSET: usize = 56;
/// The smallest val/age account.
const PREFIX_END: usize = 64;

// Router layout: <val/age prefix> ++ consumer_program ++ consumer ++ creator
// ++ nonce ++ decimals ++ bump ++ name.
//
// `name` is a Borsh string: four bytes of length, then the bytes.
const ROUTER_PROGRAM: usize = 64;
const ROUTER_CONSUMER: usize = 96;
const ROUTER_CREATOR: usize = 128;
const ROUTER_NONCE: usize = 160;
const ROUTER_DECIMALS: usize = 168;
const ROUTER_BUMP: usize = 169;
const ROUTER_NAME_LEN: usize = 170;
const ROUTER_FIXED_END: usize = 174;

/// The decimal places of `val`. The router account holds the same number.
pub const VAL_DECIMALS: u8 = 18;

/// A consumer's latest `(val, age)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ValueAge {
    /// The price, at [`VAL_DECIMALS`] decimal places.
    pub val: u128,
    /// The unix time of the price.
    pub age: u64,
}

/// Why a read failed. As a [`ProgramError`] each one is `7000 + n`, in the
/// order below.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReadError {
    /// The expected program does not own the account.
    InvalidOwner,
    /// The router account is too short, or has the wrong discriminator.
    InvalidRoute,
    /// The account is too small for the val/age prefix.
    NotValAgeStore,
    /// The router exists but holds no value.
    NoValue,
    /// The account data is not available.
    AccountBorrowFailed,
}

impl From<ReadError> for ProgramError {
    fn from(e: ReadError) -> Self {
        ProgramError::Custom(7000 + e as u32)
    }
}

impl fmt::Display for ReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            ReadError::InvalidOwner => "the expected program does not own the account",
            ReadError::InvalidRoute => {
                "not a router: too short, wrong discriminator, or an unreadable name"
            }
            ReadError::NotValAgeStore => "the account is too small for the val/age prefix",
            ReadError::NoValue => "the router holds no value",
            ReadError::AccountBorrowFailed => "the account data is not available",
        })
    }
}

impl std::error::Error for ReadError {}

/// Reads `(val, age)` from a router. No CPI is necessary.
///
/// It fails with [`ReadError::NoValue`] while the router holds no value. Apply
/// your own staleness limit to `age`.
pub fn read(router: &AccountInfo) -> Result<ValueAge, ReadError> {
    let data = router
        .try_borrow_data()
        .map_err(|_| ReadError::AccountBorrowFailed)?;
    let r = parse::router(&data, router.owner)?;
    if r.age == 0 {
        return Err(ReadError::NoValue);
    }
    Ok(ValueAge {
        val: r.val,
        age: r.age,
    })
}

/// Parsers over raw account bytes, for an RPC client or an indexer. An
/// onchain reader uses [`read`]; these do fewer checks.
pub mod parse {
    use super::*;

    /// A router: the copied value, and the consumer behind it.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct Router {
        /// `keccak256(name)`.
        pub wat: [u8; 32],
        /// The price, at `decimals` decimal places.
        pub val: u128,
        /// The unix time of the price. Zero while the router holds no value.
        pub age: u64,
        /// The program that owns `consumer`.
        pub consumer_program: Pubkey,
        /// The consumer the router copies. It can change; the router cannot.
        pub consumer: Pubkey,
        /// The key that made the router. It is a PDA seed.
        pub creator: Pubkey,
        /// The creator's nonce. It is a PDA seed.
        pub nonce: u64,
        /// PDA bump seed.
        pub bump: u8,
        /// The decimal places of `val`.
        pub decimals: u8,
        /// The pair name, for example `ETH/USD`.
        pub name: String,
    }

    /// Parses a router account. It checks the owner and the discriminator.
    pub fn router(data: &[u8], owner: &Pubkey) -> Result<Router, ReadError> {
        if owner != &ROUTER_PROGRAM_ID {
            return Err(ReadError::InvalidOwner);
        }
        if data.len() < ROUTER_FIXED_END || data[..8] != ROUTER_DISCRIMINATOR {
            return Err(ReadError::InvalidRoute);
        }

        let wat: [u8; 32] = data[WAT_OFFSET..VAL_OFFSET].try_into().unwrap();
        let val = u128::from_le_bytes(data[VAL_OFFSET..AGE_OFFSET].try_into().unwrap());
        let age = u64::from_le_bytes(data[AGE_OFFSET..PREFIX_END].try_into().unwrap());

        let consumer_program =
            Pubkey::new_from_array(data[ROUTER_PROGRAM..ROUTER_CONSUMER].try_into().unwrap());
        let consumer =
            Pubkey::new_from_array(data[ROUTER_CONSUMER..ROUTER_CREATOR].try_into().unwrap());
        let creator =
            Pubkey::new_from_array(data[ROUTER_CREATOR..ROUTER_NONCE].try_into().unwrap());
        let nonce = u64::from_le_bytes(data[ROUTER_NONCE..ROUTER_DECIMALS].try_into().unwrap());
        let decimals = data[ROUTER_DECIMALS];
        let bump = data[ROUTER_BUMP];

        let name_len =
            u32::from_le_bytes(data[ROUTER_NAME_LEN..ROUTER_FIXED_END].try_into().unwrap())
                as usize;
        let name_end = ROUTER_FIXED_END
            .checked_add(name_len)
            .filter(|e| *e <= data.len())
            .ok_or(ReadError::InvalidRoute)?;
        let name = String::from_utf8(data[ROUTER_FIXED_END..name_end].to_vec())
            .map_err(|_| ReadError::InvalidRoute)?;

        Ok(Router {
            wat,
            val,
            age,
            consumer_program,
            consumer,
            creator,
            nonce,
            decimals,
            bump,
            name,
        })
    }

    /// Parses the `(val, age)` prefix of a consumer account.
    /// `linked_program` must own it. Fails while the consumer holds no value.
    pub fn store(
        data: &[u8],
        owner: &Pubkey,
        linked_program: &Pubkey,
    ) -> Result<ValueAge, ReadError> {
        if owner != linked_program {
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

    /// The `wat` of a router or a consumer. After a migration the two can
    /// differ.
    pub fn wat(data: &[u8]) -> Result<[u8; 32], ReadError> {
        if data.len() < PREFIX_END {
            return Err(ReadError::NotValAgeStore);
        }
        Ok(data[WAT_OFFSET..VAL_OFFSET].try_into().unwrap())
    }
}

// These tests compare the constants above with the real program crates. The
// crates are dev-dependencies. A user of this SDK does not get them.
#[cfg(test)]
mod tests {
    use super::*;
    use anchor_lang::{AnchorSerialize, Discriminator};

    fn account_bytes<T: AnchorSerialize>(disc: &[u8], value: &T) -> Vec<u8> {
        let mut data = disc.to_vec();
        value.serialize(&mut data).unwrap();
        data
    }

    fn a_router() -> uscribe_single_val_router::Router {
        uscribe_single_val_router::Router {
            wat: [7u8; 32],
            val: 3000u128 * 10u128.pow(18),
            age: 1_784_620_000,
            consumer_program: Pubkey::new_unique(),
            consumer: Pubkey::new_unique(),
            creator: Pubkey::new_unique(),
            nonce: 5,
            bump: 254,
            decimals: 18,
            name: "ETH/USD".into(),
        }
    }

    /// The first seed of a router PDA.
    const ROUTER_SEED: &[u8] = b"router";

    /// Builds a router account the way the program writes it, at its own PDA.
    fn router_account(val: u128, age: u64) -> (Pubkey, Vec<u8>) {
        let creator = Pubkey::new_unique();
        let nonce = 11u64;
        let (key, bump) = Pubkey::find_program_address(
            &[ROUTER_SEED, creator.as_ref(), &nonce.to_le_bytes()],
            &ROUTER_PROGRAM_ID,
        );
        let router = uscribe_single_val_router::Router {
            wat: [3u8; 32],
            val,
            age,
            consumer_program: Pubkey::new_unique(),
            consumer: Pubkey::new_unique(),
            creator,
            nonce,
            bump,
            decimals: 18,
            name: "ETH/USD".into(),
        };
        (
            key,
            account_bytes(uscribe_single_val_router::Router::DISCRIMINATOR, &router),
        )
    }

    /// `read` gives the value of a router account at its own PDA.
    #[test]
    fn read_accepts_a_router_at_its_own_pda() {
        let (key, mut data) = router_account(42 * 10u128.pow(18), 1_784_620_000);
        let mut lamports = 1u64;
        let info = AccountInfo::new(
            &key,
            false,
            false,
            &mut lamports,
            &mut data,
            &ROUTER_PROGRAM_ID,
            false,
        );
        assert_eq!(
            read(&info).unwrap(),
            ValueAge {
                val: 42 * 10u128.pow(18),
                age: 1_784_620_000
            }
        );
    }

    /// A different program must not own the account.
    #[test]
    fn read_rejects_a_foreign_owner() {
        let (key, mut data) = router_account(1, 2);
        let mut lamports = 1u64;
        let other = Pubkey::new_unique();
        let info = AccountInfo::new(&key, false, false, &mut lamports, &mut data, &other, false);
        assert_eq!(read(&info), Err(ReadError::InvalidOwner));
    }

    /// A router with no value gives `NoValue`, not a zero price.
    #[test]
    fn read_rejects_a_router_with_no_value() {
        let (key, mut data) = router_account(0, 0);
        let mut lamports = 1u64;
        let info = AccountInfo::new(
            &key,
            false,
            false,
            &mut lamports,
            &mut data,
            &ROUTER_PROGRAM_ID,
            false,
        );
        assert_eq!(read(&info), Err(ReadError::NoValue));
    }

    #[test]
    fn router_discriminator_matches() {
        assert_eq!(
            uscribe_single_val_router::Router::DISCRIMINATOR,
            ROUTER_DISCRIMINATOR
        );
    }

    #[test]
    fn router_id_matches() {
        assert_eq!(uscribe_single_val_router::ID, ROUTER_PROGRAM_ID);
    }

    /// The consumer builds the `pull` CPI by hand. Thus its discriminator
    /// must stay equal to the router's.
    #[test]
    fn pull_discriminator_matches() {
        assert_eq!(
            uscribe_single_val_router::instruction::Pull::DISCRIMINATOR,
            uscribe_single_val_consumer::PULL_DISCRIMINATOR
        );
    }

    #[test]
    fn decimals_match_the_router() {
        assert_eq!(uscribe_single_val_router::Router::DECIMALS, VAL_DECIMALS);
    }

    #[test]
    fn router_layout_matches() {
        let router = a_router();
        let data = account_bytes(uscribe_single_val_router::Router::DISCRIMINATOR, &router);
        assert_eq!(data.len(), ROUTER_FIXED_END + router.name.len());
        let parsed = parse::router(&data, &ROUTER_PROGRAM_ID).unwrap();
        assert_eq!(parsed.wat, router.wat);
        assert_eq!(parsed.val, router.val);
        assert_eq!(parsed.age, router.age);
        assert_eq!(parsed.consumer_program, router.consumer_program);
        assert_eq!(parsed.consumer, router.consumer);
        assert_eq!(parsed.creator, router.creator);
        assert_eq!(parsed.nonce, router.nonce);
        assert_eq!(parsed.bump, router.bump);
        assert_eq!(parsed.decimals, router.decimals);
        assert_eq!(parsed.name, router.name);
    }

    /// The router account alone names its pair and its scale.
    #[test]
    fn a_router_names_its_pair() {
        let mut router = a_router();
        router.name = "BTC/USD".into();
        let data = account_bytes(uscribe_single_val_router::Router::DISCRIMINATOR, &router);
        let parsed = parse::router(&data, &ROUTER_PROGRAM_ID).unwrap();
        assert_eq!(parsed.name, "BTC/USD");
        assert_eq!(parsed.decimals, VAL_DECIMALS);
    }

    /// A router and a consumer store expose the same `wat ++ val ++ age`
    /// prefix, so one parser reads either.
    #[test]
    fn router_and_store_share_the_val_age_abi() {
        let router = a_router();
        let router_data = account_bytes(uscribe_single_val_router::Router::DISCRIMINATOR, &router);

        let store = uscribe_single_val_consumer::Consumer {
            wat: router.wat,
            val: router.val,
            age: router.age,
            verifier_program: Pubkey::new_unique(),
            verifier_config: Pubkey::new_unique(),
            router_program: uscribe_single_val_router::ID,
            router: Pubkey::new_unique(),
            creator: Pubkey::new_unique(),
            nonce: 3,
            bump: 255,
            decimals: 18,
            name: "ETH/USD".into(),
            proof_uri: "ipfs://demo".into(),
        };
        let store_data =
            account_bytes(uscribe_single_val_consumer::Consumer::DISCRIMINATOR, &store);

        let owner = Pubkey::new_unique();
        let from_store = parse::store(&store_data, &owner, &owner).unwrap();
        let from_router = parse::store(&router_data, &owner, &owner).unwrap();
        assert_eq!(from_store, from_router);
        assert_eq!(
            from_store,
            ValueAge {
                val: router.val,
                age: router.age
            }
        );
        assert_eq!(
            parse::wat(&router_data).unwrap(),
            parse::wat(&store_data).unwrap()
        );
    }

    #[test]
    fn no_value_and_bad_owner_rejected() {
        let mut data = vec![0u8; PREFIX_END];
        let owner = Pubkey::new_unique();
        assert_eq!(parse::store(&data, &owner, &owner), Err(ReadError::NoValue));
        data[AGE_OFFSET] = 1;
        let other = Pubkey::new_unique();
        assert_eq!(
            parse::store(&data, &owner, &other),
            Err(ReadError::InvalidOwner)
        );
    }
}

// The parsers must never panic on untrusted bytes, and must read back
// anything the programs write.
#[cfg(test)]
mod proptests {
    use super::*;
    use anchor_lang::{AnchorSerialize, Discriminator};
    use proptest::prelude::*;

    fn store_bytes(wat: [u8; 32], val: u128, age: u64) -> Vec<u8> {
        let store = uscribe_single_val_consumer::Consumer {
            wat,
            val,
            age,
            verifier_program: Pubkey::new_unique(),
            verifier_config: Pubkey::new_unique(),
            router_program: uscribe_single_val_router::ID,
            router: Pubkey::new_unique(),
            creator: Pubkey::new_unique(),
            nonce: 7,
            bump: 254,
            decimals: 18,
            name: "ETH/USD".into(),
            proof_uri: "ipfs://p".into(),
        };
        let mut data = uscribe_single_val_consumer::Consumer::DISCRIMINATOR.to_vec();
        store.serialize(&mut data).unwrap();
        data
    }

    fn router_bytes(wat: [u8; 32], val: u128, age: u64) -> Vec<u8> {
        let router = uscribe_single_val_router::Router {
            wat,
            val,
            age,
            consumer_program: Pubkey::new_unique(),
            consumer: Pubkey::new_unique(),
            creator: Pubkey::new_unique(),
            nonce: 7,
            bump: 254,
            decimals: 18,
            name: "ETH/USD".into(),
        };
        let mut data = uscribe_single_val_router::Router::DISCRIMINATOR.to_vec();
        router.serialize(&mut data).unwrap();
        data
    }

    proptest! {
        /// Arbitrary bytes from an arbitrary account must never panic the
        /// parsers. They give a value or a `ReadError`.
        #[test]
        fn parsers_never_panic(data in prop::collection::vec(any::<u8>(), 0..200), which in 0..3u8) {
            let owner = Pubkey::new_unique();
            match which {
                0 => { let _ = parse::router(&data, &owner); }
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
        /// anyone but the linked program is refused however valid its bytes.
        #[test]
        fn unpoked_and_misowned_stores_are_refused(wat: [u8; 32], val: u128) {
            let owner = Pubkey::new_unique();
            let unpoked = store_bytes(wat, val, 0);
            prop_assert_eq!(parse::store(&unpoked, &owner, &owner), Err(ReadError::NoValue));

            let poked = store_bytes(wat, val, 1);
            let other = Pubkey::new_unique();
            prop_assert_eq!(parse::store(&poked, &owner, &other), Err(ReadError::InvalidOwner));
        }

        /// Any router the program can write parses back field for field.
        #[test]
        fn router_round_trips(wat: [u8; 32], val: u128, age: u64, nonce: u64, bump: u8) {
            let router = uscribe_single_val_router::Router {
                wat, val, age,
                consumer_program: Pubkey::new_unique(),
                consumer: Pubkey::new_unique(),
                creator: Pubkey::new_unique(),
                nonce,
                bump,
                decimals: 18,
                name: "ETH/USD".into(),
            };
            let mut data = uscribe_single_val_router::Router::DISCRIMINATOR.to_vec();
            router.serialize(&mut data).unwrap();

            let parsed = parse::router(&data, &ROUTER_PROGRAM_ID).unwrap();
            prop_assert_eq!(parsed.wat, router.wat);
            prop_assert_eq!(parsed.val, router.val);
            prop_assert_eq!(parsed.age, router.age);
            prop_assert_eq!(parsed.consumer_program, router.consumer_program);
            prop_assert_eq!(parsed.consumer, router.consumer);
            prop_assert_eq!(parsed.creator, router.creator);
            prop_assert_eq!(parsed.nonce, router.nonce);
            prop_assert_eq!(parsed.bump, router.bump);
        }

        /// The val/age prefix reads the same from a router and a consumer.
        /// Thus one parser reads both.
        #[test]
        fn router_and_store_prefixes_agree(wat: [u8; 32], val: u128, age in 1u64..=u64::MAX) {
            let owner = Pubkey::new_unique();
            let from_router = parse::store(&router_bytes(wat, val, age), &owner, &owner);
            let from_store = parse::store(&store_bytes(wat, val, age), &owner, &owner);
            prop_assert_eq!(from_router, from_store);
            prop_assert_eq!(parse::wat(&router_bytes(wat, val, age)).unwrap(), wat);
        }

        /// An account is a router only when the router program owns it and
        /// the discriminator agrees. No other bytes can imitate one.
        #[test]
        fn router_rejects_wrong_owner_or_discriminator(
            data in prop::collection::vec(any::<u8>(), ROUTER_FIXED_END..200),
            disc: [u8; 8],
        ) {
            let mut good = data.clone();
            good[..8].copy_from_slice(&ROUTER_DISCRIMINATOR);
            prop_assert_eq!(parse::router(&good, &Pubkey::new_unique()), Err(ReadError::InvalidOwner));

            prop_assume!(disc != ROUTER_DISCRIMINATOR);
            let mut bad = data;
            bad[..8].copy_from_slice(&disc);
            prop_assert_eq!(parse::router(&bad, &ROUTER_PROGRAM_ID), Err(ReadError::InvalidRoute));
        }
    }
}
